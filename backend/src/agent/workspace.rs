use super::{job::Job, read_optional_json, sha256, valid_digest};
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 50_000;
const MAX_WORKSPACE_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MIN_FREE_BYTES: u64 = 64 * 1024 * 1024;
const RETAINED_JOBS: usize = 3;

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
        ensure!(manifest.files.len() <= MAX_FILES, "源码文件数超出限制");
        let mut blobs = BTreeMap::new();
        let mut tree = HashMap::new();
        let mut previous = "";
        let mut bytes = 0u64;
        for item in &manifest.files {
            ensure!(
                item.path.as_str() > previous
                    && valid_relative_path(&item.path)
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
        let serialized = serde_json::to_vec(&manifest)?;
        ensure!(
            serialized.len() <= MAX_MANIFEST_BYTES,
            "源码清单超出大小限制"
        );
        Ok(Self {
            manifest,
            revision: sha256(&serialized),
            blobs,
            bytes,
        })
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
        for item in &self.manifest.files {
            ensure!(!cancel.is_cancelled(), "任务已取消");
            let mut source = File::open(workspace.blob_path(&item.digest))?;
            let destination = output.join(&item.path);
            fs::create_dir_all(destination.parent().context("源文件缺少上级目录")?)?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(if item.executable { 0o700 } else { 0o600 });
            }
            let mut target = options.open(&destination)?;
            let mut remaining = item.size;
            loop {
                ensure!(!cancel.is_cancelled(), "任务已取消");
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(read as u64)
                    .context("目标节点的源码缓存大小有误")?;
                target.write_all(&buffer[..read])?;
            }
            ensure!(remaining == 0, "目标节点的源码缓存不完整");
        }
        Ok(())
    }
}

pub(super) fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && path.split('/').take(129).count() <= 128
        && path.split('/').all(|name| {
            !name.is_empty()
                && !name.ends_with(['.', ' '])
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || "\\:\"<>|?*".contains(ch))
                && !windows_reserved_name(name)
        })
}

fn windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn check_path_tree<'a>(
    mut children: &mut HashMap<String, PathEntry<'a>>,
    path: &'a str,
) -> Result<()> {
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        let is_file = parts.peek().is_none();
        let entry = children
            .entry(name.to_lowercase())
            .or_insert_with(|| PathEntry {
                name,
                is_file,
                children: HashMap::new(),
            });
        ensure!(
            entry.name == name && entry.is_file == is_file,
            "文件清单包含大小写冲突或文件与目录重名：{path}"
        );
        children = &mut entry.children;
    }
    Ok(())
}

struct PathEntry<'a> {
    name: &'a str,
    is_file: bool,
    children: HashMap<String, PathEntry<'a>>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct SyncPlan {
    pub(crate) revision: String,
    pub(crate) missing: Vec<String>,
}

#[derive(Default)]
pub(crate) struct SyncState {
    pending: Option<Snapshot>,
}

impl SyncState {
    pub(crate) fn blob_size(&self, revision: &str, digest: &str) -> Option<u64> {
        self.pending
            .as_ref()
            .filter(|pending| pending.revision == revision)?
            .blobs
            .get(digest)
            .copied()
    }
}

pub(crate) struct Workspace {
    root: PathBuf,
    syncing: Arc<Mutex<SyncState>>,
    pub(crate) jobs: SyncMutex<VecDeque<Arc<Job>>>,
    pub(crate) stopping: CancellationToken,
}

impl Workspace {
    pub(super) fn new(root: PathBuf, stopping: CancellationToken) -> Self {
        Self {
            root,
            stopping,
            syncing: Arc::default(),
            jobs: SyncMutex::default(),
        }
    }

    pub(crate) fn grant_path(&self) -> PathBuf {
        self.root.join("grant.json")
    }

    pub(crate) async fn revoked(&self) {
        let path = self.grant_path();
        while tokio::fs::metadata(&path).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub(crate) fn try_sync(&self) -> Option<OwnedMutexGuard<SyncState>> {
        self.syncing.clone().try_lock_owned().ok()
    }

    pub(crate) fn blobs_path(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub(crate) fn blob_path(&self, digest: &str) -> PathBuf {
        self.blobs_path().join(digest)
    }

    fn current_path(&self) -> PathBuf {
        self.root.join("current.json")
    }

    pub(crate) fn current(&self) -> Result<Option<Snapshot>> {
        read_optional_json(&self.current_path(), MAX_MANIFEST_BYTES)?
            .map(Snapshot::new)
            .transpose()
    }

    pub(crate) fn has_blob(&self, digest: &str, size: u64) -> Result<bool> {
        match fs::symlink_metadata(self.blob_path(digest)) {
            Ok(metadata) => Ok(metadata.is_file() && metadata.len() == size),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn prepare(&self, sync: &mut SyncState, snapshot: Snapshot) -> Result<SyncPlan> {
        fs::create_dir_all(self.blobs_path())?;
        let current = self.current()?;
        self.prune_blobs(current.as_ref(), Some(&snapshot))?;
        let plan = SyncPlan {
            revision: snapshot.revision.clone(),
            missing: self.missing(&snapshot)?,
        };
        sync.pending = Some(snapshot);
        Ok(plan)
    }

    pub(crate) fn commit(&self, sync: &mut SyncState, revision: &str) -> Result<Option<SyncPlan>> {
        let current = self.current()?;
        let pending = sync
            .pending
            .as_ref()
            .filter(|pending| pending.revision == revision);
        let Some(snapshot) =
            pending.or_else(|| current.as_ref().filter(|item| item.revision == revision))
        else {
            return Ok(None);
        };
        let plan = SyncPlan {
            revision: revision.to_owned(),
            missing: self.missing(snapshot)?,
        };
        if pending.is_some() && plan.missing.is_empty() {
            crate::fsutil::atomic_write_json(&self.current_path(), &snapshot.manifest)?;
            if let Err(error) = self.prune_blobs(Some(snapshot), None) {
                eprintln!("清理 Agent 源码缓存失败：{error:#}");
            }
            sync.pending = None;
        }
        Ok(Some(plan))
    }

    fn missing(&self, snapshot: &Snapshot) -> Result<Vec<String>> {
        let mut missing = Vec::new();
        for (digest, size) in &snapshot.blobs {
            if !self.has_blob(digest, *size)? {
                missing.push(digest.clone());
            }
        }
        Ok(missing)
    }

    fn prune_blobs(&self, current: Option<&Snapshot>, pending: Option<&Snapshot>) -> Result<()> {
        for entry in fs::read_dir(self.blobs_path())? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let keep = current.is_some_and(|snapshot| snapshot.blobs.contains_key(name))
                || pending.is_some_and(|snapshot| snapshot.blobs.contains_key(name));
            if !keep && (valid_digest(name) || name.starts_with(".upload-")) {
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
        self.jobs.lock().iter().find(|job| job.id == id).cloned()
    }

    pub(crate) fn remember_job(jobs: &mut VecDeque<Arc<Job>>, job: Arc<Job>) -> Option<Arc<Job>> {
        jobs.push_back(job);
        if jobs.len() > RETAINED_JOBS {
            return jobs.pop_front();
        }
        None
    }
}
