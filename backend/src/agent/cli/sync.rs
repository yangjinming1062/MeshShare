use super::super::{
    workspace::{valid_relative_path, FileEntry},
    Manifest, Snapshot, SyncPlan,
};
use super::{checked, json, request_json, Remote};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{Body, Method};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use tokio_util::io::ReaderStream;
use walkdir::WalkDir;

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
    let (snapshot, files) =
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
    for digest in &missing {
        let path = files.get(digest).context("目标要求上传清单之外的文件")?;
        let file = tokio::fs::File::open(path).await?;
        let body = Body::wrap_stream(ReaderStream::new(file));
        checked(
            remote
                .request(Method::PUT, &format!("/sync/{revision}/{digest}"))
                .body(body)
                .send()
                .await
                .with_context(|| format!("上传 {} 失败", path.display()))?,
        )
        .await?;
    }
    let committed: SyncPlan =
        request_json(remote.request(Method::POST, &format!("/sync/{revision}"))).await?;
    ensure!(
        committed.revision == revision && committed.missing.is_empty(),
        "目标节点未提交完整源码"
    );
    json(&serde_json::json!({
        "revision": revision,
        "files": snapshot.manifest.files.len(),
        "uploaded_blobs": missing.len()
    }))
}

fn scan(
    source: &Path,
    invite: &Path,
    exclude: &[String],
) -> Result<(Snapshot, BTreeMap<String, PathBuf>)> {
    let mut files = Vec::new();
    let mut uploads = BTreeMap::new();
    for (relative, index_executable) in selected_files(source, exclude)? {
        let path = source.join(&relative);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("无法读取 {}", path.display()))
            }
        };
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
        let file = File::open(&resolved)?;
        let mut hasher = Sha256::new();
        let size = io::copy(&mut file.take(metadata.len() + 1), &mut hasher)?;
        ensure!(
            size == metadata.len(),
            "同步期间源码文件大小变化：{relative}"
        );
        let digest = format!("{:x}", hasher.finalize());
        uploads.entry(digest.clone()).or_insert(resolved);
        files.push(FileEntry {
            path: relative,
            size,
            digest,
            executable: executable(&metadata, index_executable),
        });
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

fn selected_files(source: &Path, exclude: &[String]) -> Result<BTreeMap<String, bool>> {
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
    let walker = WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            relative_path(source, entry.path()).is_none_or(|path| !excluded(&path, exclude))
        });
    for entry in walker {
        let entry = entry?;
        let relative = relative_path(source, entry.path()).context("源码路径必须是 UTF-8")?;
        if is_reparse_point(&entry.metadata()?) || entry.file_type().is_symlink() {
            bail!("源码包含链接：{relative}，可通过 --exclude 排除");
        }
        if !entry.file_type().is_dir() {
            ensure!(
                valid_relative_path(&relative),
                "无法跨平台同步文件路径：{relative}"
            );
            entries.insert(relative, false);
        }
    }
    Ok(entries)
}

fn git_files(output: &str, exclude: &[String]) -> Result<BTreeMap<String, bool>> {
    let mut files = BTreeMap::new();
    for entry in output.split_terminator('\0') {
        let (path, executable) = if let Some(path) = entry.strip_prefix("? ") {
            (path, false)
        } else {
            let (metadata, path) = entry.split_once('\t').context("无效的 Git 索引记录")?;
            let (_, mode_and_stage) = metadata.split_once(' ').context("无效的 Git 文件状态")?;
            // 冲突文件使用本侧索引（stage 2）的权限，内容仍取当前工作树。
            let executable = mode_and_stage.starts_with("100755 ")
                && (mode_and_stage.ends_with(" 0") || mode_and_stage.ends_with(" 2"));
            (path, executable)
        };
        if !excluded(path, exclude) {
            ensure!(valid_relative_path(path), "无法跨平台同步文件路径：{path}");
            *files.entry(path.to_owned()).or_default() |= executable;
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
