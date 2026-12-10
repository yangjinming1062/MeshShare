use super::super::{
    sha256_reader,
    workspace::{valid_relative_path, valid_source_path, FileEntry},
    Manifest, Snapshot, SyncPlan,
};
use super::{checked, json, request_json, Remote, IO_IDLE};
use anyhow::{bail, ensure, Context, Result};
use futures_util::{stream, StreamExt, TryStreamExt};
use reqwest::{Body, Method};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::time::{self, Instant};
use tokio_util::{bytes::Bytes, io::ReaderStream};

struct SourceFile {
    path: PathBuf,
    metadata: Metadata,
}

impl SourceFile {
    fn check(&self, metadata: &Metadata) -> io::Result<()> {
        if metadata.is_file()
            && !is_reparse_point(metadata)
            && metadata.len() == self.metadata.len()
            && metadata.modified()? == self.metadata.modified()?
            && same_file_state(metadata, &self.metadata)
        {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "同步期间源码文件发生变化：{}",
            self.path.display()
        )))
    }
}

#[cfg(unix)]
fn same_file_state(current: &Metadata, before: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    current.dev() == before.dev()
        && current.ino() == before.ino()
        && current.mode() == before.mode()
        && current.ctime() == before.ctime()
        && current.ctime_nsec() == before.ctime_nsec()
}

#[cfg(windows)]
fn same_file_state(current: &Metadata, before: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    current.creation_time() == before.creation_time()
        && current.file_attributes() == before.file_attributes()
}

pub(super) async fn sync(
    remote: &Remote,
    source: &Path,
    invite: &Path,
    exclude: Vec<String>,
) -> Result<()> {
    for path in &exclude {
        ensure!(
            valid_relative_path(path),
            "排除项必须是项目相对路径：{path}"
        );
    }
    let source = source.canonicalize().context("无法打开源码目录")?;
    ensure!(source.is_dir(), "源码路径必须是目录");
    let invite = invite.canonicalize()?;
    let (snapshot, mut files) =
        tokio::task::spawn_blocking(move || scan(&source, &invite, &exclude)).await??;
    let SyncPlan { revision, missing } = request_json(
        remote
            .request(Method::POST, "/sync")
            .json(&snapshot.manifest),
    )
    .await?;
    ensure!(
        revision == snapshot.revision,
        "目标节点返回的源码版本与本机不一致"
    );
    let revision_route = format!("/sync/{revision}");
    let uploaded_blobs = missing.len();
    if uploaded_blobs != 0 {
        let frames = missing
            .into_iter()
            .map(|digest| {
                let source = files
                    .remove(&digest)
                    .context("目标要求上传清单之外的文件")?;
                Ok((digest, source))
            })
            .collect::<Result<Vec<_>>>()?;
        let (activity, mut observer) = tokio::sync::watch::channel(Instant::now());
        let frames = stream::iter(frames)
            .then(|(digest, source)| async move {
                let file = tokio::fs::File::open(&source.path).await?;
                source.check(&file.metadata().await?)?;
                let header = stream::iter([Ok(Bytes::from(digest))]);
                let contents =
                    ReaderStream::with_capacity(file.take(source.metadata.len()), 128 * 1024);
                let check = stream::once(async move {
                    source.check(&tokio::fs::symlink_metadata(&source.path).await?)?;
                    Ok(Bytes::new())
                });
                Ok::<_, io::Error>(header.chain(contents).chain(check))
            })
            .try_flatten()
            .inspect_ok(move |_| {
                activity.send_replace(Instant::now());
            });
        let put = remote
            .request(Method::PUT, &revision_route)
            .body(Body::wrap_stream(frames));
        let response = tokio::select! {
            result = put.send() => result.context("上传源码失败")?,
            _ = async {
                loop {
                    let deadline = *observer.borrow_and_update() + IO_IDLE;
                    match time::timeout_at(deadline, observer.changed()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) => {
                            time::sleep_until(deadline).await;
                            break;
                        }
                        Err(_) => break,
                    }
                }
            } => bail!("源码上传长时间没有进展"),
        };
        time::timeout(IO_IDLE, checked(response))
            .await
            .context("等待源码上传确认超时")??;
    }
    let committed: SyncPlan = request_json(remote.request(Method::POST, &revision_route)).await?;
    ensure!(
        committed.revision == revision && committed.missing.is_empty(),
        "目标节点未提交完整源码"
    );
    json(&serde_json::json!({
        "revision": revision,
        "files": snapshot.manifest.files.len(),
        "uploaded_blobs": uploaded_blobs
    }))
}

fn scan(
    source: &Path,
    invite: &Path,
    exclude: &[String],
) -> Result<(Snapshot, BTreeMap<String, Arc<SourceFile>>)> {
    let mut files = Vec::new();
    let mut uploads = BTreeMap::new();
    let mut scanned = Vec::new();
    let mut deleted = Vec::new();
    let mut buffer = vec![0; 128 * 1024];
    for (relative, selection) in selected_files(source, exclude)? {
        let portable = valid_source_path(&relative);
        ensure!(
            portable || valid_relative_path(&relative),
            "无法跨平台同步文件路径：{relative}"
        );
        let path = source.join(&relative);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && selection.deleted => {
                deleted.push(path);
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && selection.sparse => {
                bail!("稀疏工作树未检出源码：{relative}，请检出该文件或用 --exclude 排除");
            }
            Err(error) => {
                return Err(error).with_context(|| format!("无法读取 {}", path.display()))
            }
        };
        ensure!(!selection.deleted, "同步期间源码文件重新出现：{relative}");
        ensure!(
            metadata.is_file() && !is_reparse_point(&metadata),
            "源码包含链接或非普通文件：{relative}，可通过 --exclude 排除"
        );
        let resolved = path.canonicalize()?;
        ensure!(
            resolved.starts_with(source),
            "源码文件超出项目目录：{relative}"
        );
        if resolved == invite {
            continue;
        }
        ensure!(
            portable,
            "无法跨平台同步文件路径：{relative}，可通过 --exclude 排除"
        );
        let mut file = File::open(&resolved)?;
        let executable = executable(&metadata, selection.executable);
        let input = Arc::new(SourceFile { path, metadata });
        input.check(&file.metadata()?)?;
        let (size, digest) = sha256_reader(
            (&mut file).take(input.metadata.len().saturating_add(1)),
            &mut buffer,
        )?;
        ensure!(
            size == input.metadata.len(),
            "同步期间源码文件大小变化：{relative}"
        );
        input.check(&file.metadata()?)?;
        scanned.push(input.clone());
        uploads.entry(digest.clone()).or_insert(input);
        files.push(FileEntry {
            path: relative,
            size,
            digest,
            executable,
        });
    }
    for input in scanned {
        let metadata = fs::symlink_metadata(&input.path)
            .with_context(|| format!("同步期间无法再次读取 {}", input.path.display()))?;
        input.check(&metadata)?;
    }
    for path in deleted {
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("无法再次检查 {}", path.display()))
            }
            Ok(_) => bail!("同步期间源码文件重新出现：{}", path.display()),
        }
    }
    Ok((Snapshot::new(Manifest { files })?, uploads))
}

fn excluded(path: &str, exclude: &[String]) -> bool {
    path.split('/')
        .any(|part| part.eq_ignore_ascii_case(".git"))
        || exclude.iter().any(|item| {
            path == item
                || path
                    .strip_prefix(item)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
}

#[derive(Default)]
struct Selection {
    executable: bool,
    deleted: bool,
    sparse: bool,
}

fn selected_files(source: &Path, exclude: &[String]) -> Result<BTreeMap<String, Selection>> {
    if source
        .ancestors()
        .any(|parent| parent.join(".git").exists())
    {
        let output = std::process::Command::new("git")
            .args([
                "ls-files",
                "-z",
                "-t",
                "--stage",
                "--cached",
                "--deleted",
                "--others",
                "--exclude-standard",
                "--",
                ".",
            ])
            .current_dir(source)
            .output()
            .context("同步 Git 目录时需要 git 来读取项目文件与忽略规则")?;
        ensure!(
            output.status.success(),
            "Git 文件选择失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return git_files(std::str::from_utf8(&output.stdout)?, exclude);
    }
    let mut entries = BTreeMap::new();
    let mut directories = vec![source.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            let relative = relative_path(source, &path).context("源码路径必须是 UTF-8")?;
            if excluded(&relative, exclude) {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            ensure!(
                !is_reparse_point(&metadata),
                "源码包含链接：{relative}，可通过 --exclude 排除"
            );
            if metadata.is_dir() {
                directories.push(path);
            } else {
                entries.insert(relative, Selection::default());
            }
        }
    }
    Ok(entries)
}

fn git_files(output: &str, exclude: &[String]) -> Result<BTreeMap<String, Selection>> {
    let mut files: BTreeMap<String, Selection> = BTreeMap::new();
    for entry in output.split_terminator('\0') {
        let (kind, record) = entry.split_once(' ').context("无效的 Git 文件状态")?;
        let (path, executable) = if kind == "?" {
            (record, false)
        } else {
            let (mode_and_stage, path) = record.split_once('\t').context("无效的 Git 索引记录")?;
            // 冲突文件使用本侧索引（stage 2）的权限，内容仍取当前工作树。
            let executable = mode_and_stage.starts_with("100755 ")
                && (mode_and_stage.ends_with(" 0") || mode_and_stage.ends_with(" 2"));
            (path, executable)
        };
        if !excluded(path, exclude) {
            let file = files.entry(path.to_owned()).or_default();
            file.executable |= executable;
            file.deleted |= kind == "R";
            file.sparse |= kind == "S";
        }
    }
    Ok(files)
}

fn relative_path(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()?
        .iter()
        .map(|component| component.to_str())
        .collect::<Option<Vec<_>>>()
        .map(|segments| segments.join("/"))
}

#[cfg(windows)]
fn is_reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(unix)]
fn executable(metadata: &Metadata, _index_executable: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn executable(_metadata: &Metadata, index_executable: bool) -> bool {
    index_executable
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::process::Command;

    #[cfg(unix)]
    #[test]
    fn source_scan_detects_a_change_to_the_executable_bit() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let input_path = root.join("script");
        fs::write(&input_path, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&input_path, fs::Permissions::from_mode(0o600)).unwrap();
        let (_, uploads) = scan(&root, &root.join("invite"), &[]).unwrap();
        let source = uploads.into_values().next().unwrap();
        fs::set_permissions(&input_path, fs::Permissions::from_mode(0o700)).unwrap();
        let current = fs::symlink_metadata(&input_path).unwrap();
        assert_eq!(
            source.metadata.modified().unwrap(),
            current.modified().unwrap()
        );
        assert!(source.check(&current).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn source_scan_can_exclude_or_rename_an_old_long_name() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let previous_name = "源".repeat(100);
        let previous_path = root.join(&previous_name);
        let invite = root.join("invite-unused.json");
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        fs::write(&previous_path, b"previous").unwrap();
        fs::write(root.join("keep.txt"), b"keep").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-f", "--", &previous_name, "keep.txt"]);

        let error = scan(&root, &invite, &[]).err().unwrap();
        assert!(error.to_string().contains(&previous_name));
        assert!(valid_relative_path(&previous_name));
        let (excluded, _) = scan(&root, &invite, &[previous_name]).unwrap();
        assert_eq!(excluded.manifest.files.len(), 1);
        assert_eq!(excluded.manifest.files[0].path, "keep.txt");

        fs::rename(previous_path, root.join("renamed.txt")).unwrap();
        let (renamed, _) = scan(&root, &invite, &[]).unwrap();
        assert_eq!(renamed.manifest.files.len(), 2);
        assert_eq!(renamed.manifest.files[1].path, "renamed.txt");
    }

    #[test]
    fn sparse_worktree_requires_checkout_or_explicit_exclusion() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-q"]);
        fs::create_dir(root.join("docs")).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("docs/readme"), "readme").unwrap();
        fs::write(root.join("docs/deleted"), "removed").unwrap();
        fs::write(root.join("src/part"), "part").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=MeshShare Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ]);
        git(&["sparse-checkout", "set", "--cone", "docs"]);
        fs::remove_file(root.join("docs/deleted")).unwrap();
        fs::write(root.join("docs/readme"), "dirty content").unwrap();
        let invite = root.join("invite-unused.json");
        let error = scan(&root, &invite, &[]).err().unwrap();
        assert!(
            error.to_string().contains("稀疏工作树未检出源码：src/part"),
            "{error:#}"
        );
        let (snapshot, _) = scan(&root, &invite, &["src".into()]).unwrap();
        assert_eq!(snapshot.manifest.files.len(), 1);
        assert_eq!(snapshot.manifest.files[0].path, "docs/readme");
        assert_eq!(
            snapshot.manifest.files[0].digest,
            format!("{:x}", Sha256::digest("dirty content"))
        );
    }
}
