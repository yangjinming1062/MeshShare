mod cli;
mod job;
pub(crate) mod skill;
mod workspace;

use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub use cli::run_cli;
#[cfg(windows)]
pub use job::run_windows_job_child;
pub(crate) use job::{Job, JobView, RunRequest};
pub use skill::handle_installer_command;
pub(crate) use workspace::{
    Manifest, Snapshot, SyncPlan, Workspace, WorkspaceRevoked, MAX_MANIFEST_BYTES,
};

const CLI_VERSION: u32 = 1;
pub(crate) const CAPABILITY: &str = "agent.workspace.v2";
const MAX_CONFIG_BYTES: usize = 128 * 1024;
pub(crate) const API: &str = "/api/v1/agent";
pub(crate) const LOCAL_HTTPS: &str = "/api/v1/agent/local-https";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Task {
    program: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default = "default_timeout")]
    timeout_seconds: u64,
    #[serde(default)]
    artifacts: BTreeMap<String, String>,
}

fn default_timeout() -> u64 {
    1800
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Project {
    name: String,
    tasks: BTreeMap<String, Task>,
}

impl Project {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && self.name.len() <= 128,
            "项目名称为空或过长"
        );
        ensure!(
            (1..=32).contains(&self.tasks.len()),
            "项目需要配置 1 至 32 个任务"
        );
        for (name, task) in &self.tasks {
            ensure!(valid_name(name), "无效的任务名 {name}");
            ensure!(
                task.program.is_absolute() && task.program.is_file(),
                "任务 {name} 的 program 必须是目标电脑上已存在的绝对文件路径"
            );
            ensure!(
                (1..=14400).contains(&task.timeout_seconds),
                "任务 {name} 的超时须在 1 至 14400 秒之间"
            );
            ensure!(task.artifacts.len() <= 32, "任务 {name} 的产物过多");
            for (artifact, path) in &task.artifacts {
                ensure!(
                    valid_name(artifact) && workspace::valid_relative_path(path),
                    "任务 {name} 的产物名称或相对路径无效"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn view(&self) -> ProjectView {
        ProjectView {
            name: self.name.clone(),
            tasks: self.tasks.keys().cloned().collect(),
        }
    }

    pub(crate) fn task(&self, name: &str) -> Option<Task> {
        self.tasks.get(name).cloned()
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct ProjectView {
    name: String,
    tasks: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Grant {
    project: Project,
    token_hash: String,
}

#[derive(Deserialize, Serialize)]
struct Invite {
    version: u32,
    node_id: String,
    workspace_id: Uuid,
    addresses: Vec<String>,
    ca_pem: String,
    token: String,
}

pub(crate) struct Service {
    root: PathBuf,
    workspaces: Mutex<HashMap<Uuid, Arc<Workspace>>>,
    stopped: CancellationToken,
}

impl Service {
    pub(crate) fn new(data_dir: &Path) -> Self {
        let root = agent_root(data_dir);
        if let Err(error) = recover(&root) {
            eprintln!("清理 Agent 任务目录失败：{error:#}");
        }
        Self {
            root,
            workspaces: Mutex::default(),
            stopped: CancellationToken::new(),
        }
    }

    pub(crate) fn shutdown(&self) {
        self.stopped.cancel();
    }

    pub(crate) fn authorize(
        &self,
        id: Uuid,
        token: &str,
    ) -> Result<Option<(Arc<Workspace>, Project)>> {
        if token.len() != 43 || self.stopped.is_cancelled() {
            return Ok(None);
        }
        let root = self.root.join(id.to_string());
        let Some(grant) = read_optional_json::<Grant>(&root.join("grant.json"), MAX_CONFIG_BYTES)?
        else {
            self.workspaces.lock().remove(&id);
            return Ok(None);
        };
        let supplied = sha256(token.as_bytes());
        if !bool::from(supplied.as_bytes().ct_eq(grant.token_hash.as_bytes())) {
            return Ok(None);
        }
        let mut workspaces = self.workspaces.lock();
        let workspace = workspaces
            .entry(id)
            .or_insert_with(|| Arc::new(Workspace::new(root, self.stopped.child_token())));
        Ok(Some((Arc::clone(workspace), grant.project)))
    }
}

fn recover(root: &Path) -> Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || entry
                .file_name()
                .to_str()
                .is_none_or(|name| Uuid::parse_str(name).is_err())
        {
            continue;
        }
        let workspace = entry.path();
        if workspace.join("grant.json").try_exists()? {
            crate::fsutil::remove_dir_if_exists(&workspace.join("runs"))?;
            workspace::remove_interrupted_uploads(&workspace)?;
        } else {
            crate::fsutil::remove_dir_if_exists(&workspace)?;
        }
    }
    Ok(())
}

fn agent_root(data_dir: &Path) -> PathBuf {
    data_dir.join("agent")
}

fn read_optional_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    limit: usize,
) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "配置或清单超出大小限制");
    serde_json::from_slice(&bytes)
        .with_context(|| format!("无法读取 {}", path.display()))
        .map(Some)
}

fn sha256(bytes: &[u8]) -> String {
    crate::fsutil::sha256_hex(digest::digest(&digest::SHA256, bytes))
}

fn sha256_reader(mut reader: impl Read, buffer: &mut [u8]) -> io::Result<(u64, String)> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut bytes = 0;
    loop {
        match reader.read(buffer) {
            Ok(0) => return Ok((bytes, crate::fsutil::sha256_hex(hash.finish()))),
            Ok(count) => {
                hash.update(&buffer[..count]);
                bytes += count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
