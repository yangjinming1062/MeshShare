use super::{job::Job, read_optional_json, sha256_reader, valid_digest};
use crate::fsutil::sha256_hex;
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex as SyncMutex;
use ring::digest;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 50_000;
const MAX_WORKSPACE_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MIN_FREE_BYTES: u64 = 64 * 1024 * 1024;
const RETAINED_JOBS: usize = 3;
const MAX_PENDING_SYNCS: usize = 8;
const SYNC_IDLE: Duration = Duration::from_secs(30 * 60);
const UPLOAD_PREFIX: &str = ".upload-";
const MAX_PATH_BYTES: usize = 4096;
const MAX_PORTABLE_COMPONENT_BYTES: usize = 255;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileEntry {
    pub(super) path: String,
    pub(super) size: u64,
    pub(super) digest: String,
    pub(super) executable: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(super) files: Vec<FileEntry>,
}

pub(crate) struct Snapshot {
    pub(super) manifest: Manifest,
    pub(crate) revision: String,
    blobs: BTreeMap<String, u64>,
    bytes: u64,
}

impl Snapshot {
    pub(crate) fn new(manifest: Manifest) -> Result<Self> {
        Self::with_component_limit(manifest, MAX_PORTABLE_COMPONENT_BYTES)
    }

    fn with_component_limit(manifest: Manifest, max_component_bytes: usize) -> Result<Self> {
        ensure!(manifest.files.len() <= MAX_FILES, "源码文件数超出限制");
        let mut blobs = BTreeMap::new();
        let mut tree = HashMap::new();
        let mut previous = "";
        let mut bytes = 0u64;
        for item in &manifest.files {
            ensure!(
                item.path.as_str() > previous
                    && relative_path_within_limit(&item.path, max_component_bytes)
                    && valid_digest(&item.digest),
                "文件清单包含无效、乱序或重复项目"
            );
            previous = &item.path;
            check_path_tree(&mut tree, &item.path)?;
            if let Some(size) = blobs.insert(item.digest.clone(), item.size) {
                ensure!(size == item.size, "相同摘要的文件大小不一致");
            }
            bytes = bytes.checked_add(item.size).context("源码大小溢出")?;
        }
        ensure!(bytes <= MAX_WORKSPACE_BYTES, "源码总大小超出限制");
        drop(tree);
        let mut digest = ManifestDigest {
            hash: digest::Context::new(&digest::SHA256),
            size: 0,
        };
        {
            let mut writer = BufWriter::new(&mut digest);
            serde_json::to_writer(&mut writer, &manifest)?;
            writer.flush()?;
        }
        Ok(Self {
            manifest,
            revision: sha256_hex(digest.hash.finish()),
            blobs,
            bytes,
        })
    }

    pub(crate) fn blob_size(&self, digest: &str) -> Option<u64> {
        self.blobs.get(digest).copied()
    }

    pub(crate) fn materialize(
        &self,
        workspace: &Workspace,
        output: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        fs::create_dir(output)?;
        ensure!(
            crate::fsutil::available_space(output)
                .is_some_and(|free| free.saturating_sub(MIN_FREE_BYTES) >= self.bytes),
            "磁盘空间不足以创建项目工作副本"
        );
        let mut buffer = vec![0u8; 128 * 1024];
        let mut parent = "";
        for item in &self.manifest.files {
            ensure!(!cancel.is_cancelled(), "任务已取消");
            let mut source = File::open(workspace.blob_path(&item.digest))
                .with_context(|| format!("无法读取源码 {}，请重新同步", item.path))?
                .take(item.size + 1);
            if let Some((directory, _)) = item.path.rsplit_once('/') {
                if directory != parent {
                    fs::create_dir_all(output.join(directory))?;
                    parent = directory;
                }
            }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(if item.executable { 0o700 } else { 0o600 });
            }
            let mut target = options.open(output.join(&item.path))?;
            let mut size = 0;
            let mut digest = digest::Context::new(&digest::SHA256);
            loop {
                ensure!(!cancel.is_cancelled(), "任务已取消");
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                size += read as u64;
                digest.update(&buffer[..read]);
                target.write_all(&buffer[..read])?;
            }
            if size != item.size || sha256_hex(digest.finish()) != item.digest {
                drop(source);
                if let Err(error) = workspace.invalidate_blob(&item.digest, item.size) {
                    eprintln!("清理损坏的 Agent 源码缓存失败：{error:#}");
                }
                bail!("目标节点的源码校验失败：{}，请重新同步", item.path);
            }
        }
        Ok(())
    }
}

struct ManifestDigest {
    hash: digest::Context,
    size: usize,
}

impl Write for ManifestDigest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.size += bytes.len();
        if self.size > MAX_MANIFEST_BYTES {
            return Err(io::Error::other("源码清单超出大小限制"));
        }
        self.hash.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn valid_relative_path(path: &str) -> bool {
    relative_path_within_limit(path, MAX_PATH_BYTES)
}

pub(super) fn valid_source_path(path: &str) -> bool {
    relative_path_within_limit(path, MAX_PORTABLE_COMPONENT_BYTES)
}

fn relative_path_within_limit(path: &str, max_component_bytes: usize) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && path.split('/').enumerate().all(|(index, name)| {
            index < 128
                && (1..=max_component_bytes).contains(&name.len())
                && !name.ends_with(['.', ' '])
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || "\\:\"<>|?*".contains(ch))
                && !windows_reserved_name(name)
        })
}

fn windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        || stem.split_at_checked(3).is_some_and(|(prefix, number)| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        })
}

type PathTree<'a> = HashMap<Cow<'a, str>, PathEntry<'a>>;

fn check_path_tree<'a>(mut children: &mut PathTree<'a>, path: &'a str) -> Result<()> {
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        let directory = parts.peek().is_some();
        let key = if name
            .bytes()
            .any(|byte| !byte.is_ascii() || byte.is_ascii_uppercase())
        {
            Cow::Owned(name.to_lowercase())
        } else {
            Cow::Borrowed(name)
        };
        let entry = children.entry(key).or_insert_with(|| PathEntry {
            name,
            children: directory.then(Box::default),
        });
        ensure!(
            entry.name == name && entry.children.is_some() == directory,
            "文件清单包含大小写冲突或文件与目录重名：{path}"
        );
        let Some(nested) = &mut entry.children else {
            break;
        };
        children = nested;
    }
    Ok(())
}

pub(super) fn remove_interrupted_uploads(workspace: &Path) -> Result<()> {
    let entries = match fs::read_dir(workspace.join("blobs")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with(UPLOAD_PREFIX)
        {
            crate::fsutil::remove_file_if_exists(&entry.path())?;
        }
    }
    Ok(())
}

struct PathEntry<'a> {
    name: &'a str,
    children: Option<Box<PathTree<'a>>>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct SyncPlan {
    pub(crate) revision: String,
    pub(crate) missing: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct WorkspaceRevoked;

impl std::fmt::Display for WorkspaceRevoked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("工作区授权已撤销或节点正在退出")
    }
}

impl std::error::Error for WorkspaceRevoked {}

struct Pending {
    snapshot: Arc<Snapshot>,
    activity: Instant,
}

#[derive(Default)]
struct SyncState {
    pending: HashMap<String, Pending>,
    pinned: Vec<Weak<Snapshot>>,
    reclaimed: bool,
}

impl SyncState {
    fn pin(&mut self, snapshot: &Arc<Snapshot>) {
        self.pinned.retain(|snapshot| snapshot.strong_count() != 0);
        let pin = Arc::downgrade(snapshot);
        if !self.pinned.iter().any(|existing| existing.ptr_eq(&pin)) {
            self.pinned.push(pin);
        }
    }
}

pub(crate) struct Workspace {
    root: PathBuf,
    syncing: SyncMutex<SyncState>,
    blob_writers: SyncMutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    pub(crate) jobs: SyncMutex<VecDeque<Arc<Job>>>,
    pub(crate) stopping: CancellationToken,
}

impl Workspace {
    pub(super) fn new(root: PathBuf, stopping: CancellationToken) -> Self {
        Self {
            root,
            stopping,
            syncing: SyncMutex::default(),
            blob_writers: SyncMutex::default(),
            jobs: SyncMutex::default(),
        }
    }

    fn grant_path(&self) -> PathBuf {
        self.root.join("grant.json")
    }

    pub(crate) fn is_authorized(&self) -> bool {
        !self.stopping.is_cancelled() && self.grant_path().is_file()
    }

    pub(crate) async fn revoked(&self) {
        let path = self.grant_path();
        while tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub(crate) fn upload_plan(&self, revision: &str) -> Option<Arc<Snapshot>> {
        let mut sync = self.syncing.lock();
        let pending = sync.pending.get_mut(revision)?;
        pending.activity = Instant::now();
        let snapshot = pending.snapshot.clone();
        sync.pin(&snapshot);
        Some(snapshot)
    }

    pub(crate) fn pin_current(&self, revision: &str) -> Result<Option<Arc<Snapshot>>> {
        let mut sync = self.syncing.lock();
        let current = self
            .current()?
            .filter(|snapshot| snapshot.revision == revision)
            .map(Arc::new);
        if let Some(snapshot) = &current {
            sync.pin(snapshot);
        }
        Ok(current)
    }

    pub(crate) fn blobs_path(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub(crate) fn blob_path(&self, digest: &str) -> PathBuf {
        self.blobs_path().join(digest)
    }

    pub(crate) fn blob_writer_lock(&self, digest: &str) -> Arc<AsyncMutex<()>> {
        let mut writers = self.blob_writers.lock();
        if let Some(writer) = writers.get(digest).and_then(Weak::upgrade) {
            return writer;
        }
        writers.retain(|_, writer| writer.strong_count() != 0);
        let writer = Arc::new(AsyncMutex::new(()));
        writers.insert(digest.to_owned(), Arc::downgrade(&writer));
        writer
    }

    fn current_path(&self) -> PathBuf {
        self.root.join("current.json")
    }

    fn current(&self) -> Result<Option<Snapshot>> {
        // 已提交的版本曾允许分量超过跨平台字节上限，保留原校验以便启动后运行或替换。
        read_optional_json(&self.current_path(), MAX_MANIFEST_BYTES)?
            .map(|manifest| Snapshot::with_component_limit(manifest, MAX_PATH_BYTES))
            .transpose()
    }

    pub(crate) fn stage_blob(
        &self,
        digest: &str,
        size: u64,
    ) -> Result<Option<tempfile::NamedTempFile>> {
        if self.has_blob(digest, size)? {
            return Ok(None);
        }
        Ok(Some(tempfile::NamedTempFile::with_prefix_in(
            UPLOAD_PREFIX,
            self.blobs_path(),
        )?))
    }

    fn has_blob(&self, digest: &str, size: u64) -> Result<bool> {
        match fs::symlink_metadata(self.blob_path(digest)) {
            Ok(metadata) => Ok(metadata.is_file() && metadata.len() == size),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn prepare(&self, snapshot: Snapshot) -> Result<Option<SyncPlan>> {
        let mut sync = self.syncing.lock();
        ensure!(self.is_authorized(), WorkspaceRevoked);
        let pending_count = sync.pending.len();
        sync.pending.retain(|_, plan| {
            plan.activity.elapsed() < SYNC_IDLE || Arc::strong_count(&plan.snapshot) > 1
        });
        sync.reclaimed &= pending_count == sync.pending.len();
        let revision = snapshot.revision.clone();
        if sync.pending.len() == MAX_PENDING_SYNCS && !sync.pending.contains_key(&revision) {
            return Ok(None);
        }
        fs::create_dir_all(self.blobs_path())?;
        if !sync.reclaimed {
            // 重启后保留这次重新提交的清单所需文件，同时回收已经失去引用的内容。
            let current = self.current()?;
            #[cfg(unix)]
            File::open(&self.root)?.sync_all()?;
            self.prune_blobs(current.as_ref(), Some(&snapshot), &sync)?;
            sync.reclaimed = true;
        }
        let plan = self.plan(&snapshot)?;
        sync.pending
            .entry(revision)
            .or_insert_with(|| Pending {
                snapshot: Arc::new(snapshot),
                activity: Instant::now(),
            })
            .activity = Instant::now();
        Ok(Some(plan))
    }

    pub(crate) fn commit(&self, revision: &str) -> Result<Option<SyncPlan>> {
        let mut sync = self.syncing.lock();
        ensure!(self.is_authorized(), WorkspaceRevoked);
        let Some(pending) = sync.pending.get(revision) else {
            return self
                .current()?
                .filter(|snapshot| snapshot.revision == revision)
                .map(|snapshot| self.plan(&snapshot))
                .transpose();
        };
        let snapshot = pending.snapshot.clone();
        let plan = self.plan(&snapshot)?;
        if plan.missing.is_empty() {
            self.publish(&snapshot)?;
            sync.pending.remove(revision);
            if let Err(error) = self.prune_blobs(Some(&snapshot), None, &sync) {
                eprintln!("清理 Agent 源码缓存失败：{error:#}");
            }
        }
        Ok(Some(plan))
    }

    fn publish(&self, snapshot: &Snapshot) -> Result<()> {
        #[cfg(unix)]
        File::open(self.blobs_path())?.sync_all()?;
        let file = tempfile::NamedTempFile::new_in(&self.root)?;
        {
            let mut writer = BufWriter::new(file.as_file());
            serde_json::to_writer(&mut writer, &snapshot.manifest)?;
            writer.flush()?;
        }
        file.as_file().sync_all()?;
        ensure!(self.is_authorized(), WorkspaceRevoked);
        replace_synced(file.into_temp_path(), &self.current_path())?;
        #[cfg(unix)]
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn finish_blob_upload(
        &self,
        temporary: Option<tempfile::TempPath>,
        revision: &str,
        digest: &str,
    ) -> Result<()> {
        let mut sync = self.syncing.lock();
        ensure!(self.is_authorized(), WorkspaceRevoked);
        if let Some(temporary) = temporary {
            replace_synced(temporary, &self.blob_path(digest))?;
        }
        if let Some(pending) = sync.pending.get_mut(revision) {
            pending.activity = Instant::now();
        }
        Ok(())
    }

    fn invalidate_blob(&self, digest: &str, expected: u64) -> Result<()> {
        let _sync = self.syncing.lock();
        let path = self.blob_path(digest);
        let file = match File::open(&path) {
            Ok(file) => file.take(expected + 1),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let (size, actual) = sha256_reader(file, &mut [0; 128 * 1024])?;
        // 复制失败后其他同步可能已写入正确内容，删除前重新核对。
        if size != expected || actual != digest {
            crate::fsutil::remove_file_if_exists(&path)?;
        }
        Ok(())
    }

    fn plan(&self, snapshot: &Snapshot) -> Result<SyncPlan> {
        let missing = if snapshot.blobs.len() > 1
            && fs::read_dir(self.blobs_path()).is_ok_and(|mut entries| entries.next().is_none())
        {
            snapshot.blobs.keys().cloned().collect()
        } else {
            let mut missing = Vec::new();
            for (digest, size) in &snapshot.blobs {
                if !self.has_blob(digest, *size)? {
                    missing.push(digest.clone());
                }
            }
            missing
        };
        Ok(SyncPlan {
            revision: snapshot.revision.clone(),
            missing,
        })
    }

    fn prune_blobs(
        &self,
        current: Option<&Snapshot>,
        incoming: Option<&Snapshot>,
        state: &SyncState,
    ) -> Result<()> {
        let pinned: Vec<_> = state.pinned.iter().filter_map(Weak::upgrade).collect();
        let keep: HashSet<_> = current
            .into_iter()
            .chain(incoming)
            .chain(state.pending.values().map(|plan| plan.snapshot.as_ref()))
            .chain(pinned.iter().map(AsRef::as_ref))
            .flat_map(|snapshot| snapshot.blobs.keys().map(String::as_str))
            .collect();
        for entry in fs::read_dir(self.blobs_path())? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if valid_digest(name) && !keep.contains(name) {
                crate::fsutil::remove_file_if_exists(&entry.path())?;
            }
        }
        Ok(())
    }

    pub(crate) fn new_run_directory(&self) -> Result<tempfile::TempDir> {
        let runs = self.root.join("runs");
        fs::create_dir_all(&runs)?;
        Ok(tempfile::tempdir_in(runs)?)
    }

    pub(crate) fn find_job(&self, id: Uuid) -> Option<Arc<Job>> {
        self.jobs.lock().iter().find(|job| job.id() == id).cloned()
    }

    pub(crate) fn remember_job(jobs: &mut VecDeque<Arc<Job>>, job: Arc<Job>) -> Option<Arc<Job>> {
        jobs.push_back(job);
        if jobs.len() > RETAINED_JOBS {
            return jobs.pop_front();
        }
        None
    }
}

#[cfg(not(windows))]
fn replace_synced(temporary: tempfile::TempPath, destination: &Path) -> io::Result<()> {
    temporary.persist(destination).map_err(|error| error.error)
}

#[cfg(windows)]
fn replace_synced(mut temporary: tempfile::TempPath, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, MOVEFILE_REPLACE_EXISTING,
        MOVEFILE_WRITE_THROUGH,
    };

    let terminated = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    };
    let source = terminated(&temporary);
    let destination = terminated(destination);
    // tempfile 使用 TEMPORARY 打开文件，发布前清除该属性并等待重命名写入。
    unsafe {
        if SetFileAttributesW(source.as_ptr(), FILE_ATTRIBUTE_NORMAL) == 0
            || MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    temporary.disable_cleanup(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::sha256;
    use sha2::Digest;

    fn snapshot(name: &str, bytes: &[u8]) -> Snapshot {
        Snapshot::new(Manifest {
            files: vec![FileEntry {
                path: name.into(),
                size: bytes.len() as u64,
                digest: sha256(bytes),
                executable: false,
            }],
        })
        .unwrap()
    }

    #[test]
    fn manifest_limits_are_checked_with_the_unchanged_revision_encoding() {
        let contents = sha256(b"shared");
        let manifest = |count| Manifest {
            files: (0..count)
                .map(|index| FileEntry {
                    path: format!("package/chunk-{index:05}.rs"),
                    size: 6,
                    digest: contents.clone(),
                    executable: false,
                })
                .collect(),
        };
        let max_files = manifest(MAX_FILES);
        let expected = format!(
            "{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&max_files).unwrap())
        );
        assert_eq!(Snapshot::new(max_files).unwrap().revision, expected);
        assert!(Snapshot::new(manifest(MAX_FILES + 1)).is_err());
        assert!(valid_source_path(&"a".repeat(255)));
        assert!(!valid_source_path(&"a".repeat(256)));
        assert!(valid_source_path(&["x"; 128].join("/")));
        assert!(!valid_source_path(&["x"; 129].join("/")));
    }

    #[test]
    fn restart_preserves_previously_committed_names_until_the_next_sync() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path().to_owned(), CancellationToken::new());
        let name = "源".repeat(100);
        let contents = b"legacy revision";
        let digest = sha256(contents);
        let manifest = Manifest {
            files: vec![FileEntry {
                path: name.clone(),
                size: contents.len() as u64,
                digest: digest.clone(),
                executable: false,
            }],
        };
        let persisted = serde_json::to_vec(&manifest).unwrap();
        let revision = sha256(&persisted);
        assert!(Snapshot::new(manifest).is_err());
        fs::write(workspace.grant_path(), []).unwrap();
        fs::create_dir(workspace.blobs_path()).unwrap();
        fs::write(workspace.blob_path(&digest), contents).unwrap();
        fs::write(workspace.current_path(), persisted).unwrap();

        let previous = workspace.pin_current(&revision).unwrap().unwrap();
        assert_eq!(previous.manifest.files[0].path, name);
        #[cfg(target_os = "macos")]
        {
            let output = directory.path().join("run");
            previous
                .materialize(&workspace, &output, &CancellationToken::new())
                .unwrap();
            assert_eq!(fs::read(output.join(&name)).unwrap(), contents);
        }

        let plan = workspace
            .prepare(snapshot("renamed.txt", contents))
            .unwrap()
            .unwrap();
        assert!(plan.missing.is_empty());
        workspace.commit(&plan.revision).unwrap().unwrap();
        assert!(workspace.pin_current(&revision).unwrap().is_none());
        assert!(workspace.pin_current(&plan.revision).unwrap().is_some());
    }

    #[test]
    fn revoked_grant_cannot_publish_a_pending_revision() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path().to_owned(), CancellationToken::new());
        let grant = workspace.grant_path();
        fs::write(&grant, []).unwrap();
        let snapshot = snapshot("input.txt", b"prepared");
        let plan = workspace.prepare(snapshot).unwrap().unwrap();
        let digest = &plan.missing[0];
        let mut staged = workspace.stage_blob(digest, 8).unwrap().unwrap();
        staged.write_all(b"prepared").unwrap();
        fs::remove_file(grant).unwrap();
        assert!(
            matches!(workspace.finish_blob_upload(Some(staged.into_temp_path()), &plan.revision, digest), Err(error) if error.is::<WorkspaceRevoked>())
        );
        assert!(
            matches!(workspace.commit(&plan.revision), Err(error) if error.is::<WorkspaceRevoked>())
        );
        assert!(!workspace.current_path().exists());
        assert_eq!(fs::read_dir(workspace.blobs_path()).unwrap().count(), 0);
    }

    #[test]
    fn garbage_collection_reclaims_interrupted_uploads_and_keeps_referenced_content() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("grant.json"), []).unwrap();
        let workspace = || Workspace::new(dir.path().to_owned(), CancellationToken::new());
        let target = workspace();
        let current = target
            .prepare(snapshot("first", b"current"))
            .unwrap()
            .unwrap();
        let blob = |bytes: &[u8]| dir.path().join("blobs").join(sha256(bytes));
        fs::write(blob(b"current"), b"current").unwrap();
        target.commit(&current.revision).unwrap().unwrap();

        fs::write(blob(b"expired"), b"expired").unwrap();
        fs::write(blob(b"resume"), b"resume").unwrap();
        target
            .prepare(snapshot("first", b"current"))
            .unwrap()
            .unwrap();
        assert!(blob(b"expired").exists(), "warm prepare should avoid GC");
        drop(target);

        let restarted = workspace();
        let resumed = restarted
            .prepare(snapshot("second", b"resume"))
            .unwrap()
            .unwrap();
        assert!(resumed.missing.is_empty());
        assert!(!blob(b"expired").exists());
        assert!(blob(b"current").exists());
        assert!(blob(b"resume").exists());

        for bytes in [b"abandoned", b"uploading"] {
            fs::write(blob(bytes), bytes).unwrap();
            restarted
                .prepare(snapshot("third", bytes))
                .unwrap()
                .unwrap();
        }
        let uploading = restarted
            .upload_plan(&snapshot("third", b"uploading").revision)
            .unwrap();
        for pending in restarted.syncing.lock().pending.values_mut() {
            pending.activity = Instant::now() - SYNC_IDLE;
        }
        restarted
            .prepare(snapshot("second", b"resume"))
            .unwrap()
            .unwrap();
        assert!(!blob(b"abandoned").exists());
        assert!(blob(b"uploading").exists());
        assert!(blob(b"current").exists());
        assert!(blob(b"resume").exists());
        drop(uploading);
    }
}
