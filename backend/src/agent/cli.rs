mod sync;

use super::{
    agent_root, read_optional_json, sha256, valid_digest, valid_name, Grant, Invite, JobView,
    Project, ProjectView, RunRequest, API, CAPABILITY, CLI_VERSION, LOCAL_HTTPS, MAX_CONFIG_BYTES,
};
use crate::model::{NodeInfo, PeerInfo, PROTOCOL_VERSION, TARGET_HEADER};
use crate::runtime::{fetch_node_info, is_allowed_peer_address, node_http_client};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::future::join_all;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

const HELP: &str = r#"meshshare-cli [--port PORT] [--data-dir PATH] <command>

  devices                                  本机信息、已连接设备和设备能力
  skill                                    查看附带的 Skill，并刷新当前账户的发现链接
  grant PROJECT.json INVITE.json            在任务目标机创建项目授权
  revoke WORKSPACE_ID                      在任务目标机撤销项目授权
  tasks INVITE.json                         查看已获授权的任务
  sync INVITE.json SOURCE [--exclude PATH]   同步当前源码，返回 revision，可重复排除项目相对路径
  run INVITE.json TASK REVISION [--id UUID]  提交已配置任务，返回 job_id
  status INVITE.json JOB_ID                  查询退出状态、日志与产物
  wait INVITE.json JOB_ID                    等待任务结束，失败时返回非零退出码
  cancel INVITE.json JOB_ID                  请求取消任务
  fetch INVITE.json JOB_ID ARTIFACT OUTPUT   下载一个已配置的任务产物

业务命令需要运行中的本机 MeshShare 节点。--port 可选择本机 HTTP 端口。
--data-dir 供 grant 和 revoke 指定本机节点数据目录。
业务结果输出为 JSON。授权文件包含凭据，请保存到操作系统用户的私有目录。"#;
const VERSION: &str = match option_env!("MESHSHARE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
const IO_IDLE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Options {
    port: Option<u16>,
    data_dir: Option<PathBuf>,
}

#[derive(Serialize)]
struct Devices {
    local: NodeInfo,
    peers: Vec<PeerInfo>,
}

struct LocalNode {
    client: Client,
    base: String,
    info: NodeInfo,
}

impl LocalNode {
    async fn find(port: Option<u16>) -> Result<Self> {
        let client = node_http_client().timeout(Duration::from_secs(2)).build()?;
        let addresses = port.map_or_else(|| crate::NODE_PORTS.clone(), |port| port..=port);
        let probes = addresses.map(|port| {
            let client = &client;
            async move {
                let base = format!("http://127.0.0.1:{port}");
                let info = fetch_node_info(client, &base).await.ok()?;
                (info.protocol_version == PROTOCOL_VERSION && info.port == port)
                    .then_some((base, info))
            }
        });
        let mut nodes = join_all(probes).await.into_iter().flatten();
        let (base, info) = nodes.next().context("找不到运行中的本机 MeshShare 节点")?;
        ensure!(
            nodes.next().is_none(),
            "有多个本机节点，请用 --port 指定目标"
        );
        ensure!(
            info.capabilities
                .iter()
                .any(|capability| capability == CAPABILITY),
            "本机 MeshShare 节点版本不支持 Agent 工作区，请更新本机节点"
        );
        Ok(Self { client, base, info })
    }

    async fn peers(&self) -> Result<Vec<PeerInfo>> {
        request_json(
            self.client
                .get(format!("{}/api/v1/peers", self.base))
                .header(TARGET_HEADER, &self.info.node_id),
        )
        .await
    }

    async fn https_port(&self) -> Result<u16> {
        request_json(
            self.client
                .get(format!("{}{LOCAL_HTTPS}", self.base))
                .header(TARGET_HEADER, &self.info.node_id),
        )
        .await
    }
}

struct Remote {
    client: Client,
    base: String,
    invite: Invite,
}

impl Remote {
    async fn connect(local: &LocalNode, path: &Path) -> Result<Self> {
        let invite: Invite = read_optional_json(path, MAX_CONFIG_BYTES)?
            .with_context(|| format!("授权文件不存在：{}", path.display()))?;
        ensure!(invite.version == CLI_VERSION, "授权文件版本不受支持");
        let client = node_http_client()
            .connect_timeout(Duration::from_secs(4))
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(invite.ca_pem.as_bytes())?)
            .build()?;
        let mut addresses = Vec::new();
        if local.info.node_id == invite.node_id {
            if let Ok(port) = local.https_port().await {
                addresses.push(format!("https://127.0.0.1:{port}"));
            }
            addresses.extend(
                local
                    .info
                    .mobile_addresses
                    .iter()
                    .map(|address| address.url.clone()),
            );
        } else {
            addresses.extend(
                local
                    .peers()
                    .await?
                    .into_iter()
                    .filter(|peer| peer.online && peer.node_id == invite.node_id)
                    .flat_map(|peer| peer.mobile_addresses.into_iter().map(|address| address.url)),
            );
        }
        addresses.extend(invite.addresses.iter().cloned());
        let mut seen = HashSet::new();
        for base in addresses.into_iter().filter_map(secure_base) {
            if !seen.insert(base.clone()) {
                continue;
            }
            let probe =
                tokio::time::timeout(Duration::from_secs(5), fetch_node_info(&client, &base)).await;
            if matches!(probe, Ok(Ok(info)) if info.matches_target(&invite.node_id) && info.capabilities.iter().any(|capability| capability == CAPABILITY))
            {
                return Ok(Self {
                    client,
                    base,
                    invite,
                });
            }
        }
        bail!(
            "无法通过授权证书连接目标设备 {}，请确认目标在线且节点身份未变更",
            invite.node_id
        );
    }

    fn request(&self, method: Method, suffix: &str) -> RequestBuilder {
        self.client
            .request(
                method,
                format!("{}{API}/{}{suffix}", self.base, self.invite.workspace_id),
            )
            .header(TARGET_HEADER, &self.invite.node_id)
            .bearer_auth(&self.invite.token)
    }

    async fn status(&self, id: Uuid) -> Result<JobView> {
        request_json(self.request(Method::GET, &format!("/jobs/{id}"))).await
    }
}

fn secure_base(raw: String) -> Option<String> {
    let url = Url::parse(&raw).ok()?;
    (url.scheme() == "https"
        && url.host_str()?.parse().is_ok_and(is_allowed_peer_address)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.origin().ascii_serialization())
}

fn json(value: &impl Serialize) -> Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value)?;
    writeln!(&mut stdout)?;
    Ok(())
}

async fn checked(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let message = tokio::time::timeout(
        IO_IDLE,
        crate::http::bounded_body(response, 4096, |_, _| {}),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|bytes| serde_json::from_slice::<ErrorReply>(&bytes).ok())
    .map(|reply| reply.error)
    .unwrap_or_else(|| "目标设备未接受请求".to_owned());
    Err(Rejected { status, message }.into())
}

#[derive(Debug)]
struct Rejected {
    status: StatusCode,
    message: String,
}

impl fmt::Display for Rejected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "HTTP {}：{}", self.status, self.message)
    }
}

impl std::error::Error for Rejected {}

#[derive(Deserialize)]
struct ErrorReply {
    error: String,
}

async fn request_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    let response = tokio::time::timeout(IO_IDLE, request.send())
        .await
        .context("等待目标接口响应超时")??;
    let response = checked(response).await?;
    let bytes = crate::http::bounded_body_with_idle_timeout(
        response,
        8 * 1024 * 1024,
        Some(IO_IDLE),
        |_, _| {},
    )
    .await?;
    serde_json::from_slice(&bytes).context("目标接口返回了无法识别的 JSON")
}

type Arguments = std::iter::Peekable<std::vec::IntoIter<OsString>>;

fn required(args: &mut Arguments, name: &str) -> Result<OsString> {
    args.next().with_context(|| format!("缺少参数 {name}"))
}

fn string(args: &mut Arguments, name: &str) -> Result<String> {
    required(args, name)?
        .into_string()
        .map_err(|_| anyhow!("{name} 必须是 UTF-8"))
}

fn end(args: &mut Arguments) -> Result<()> {
    ensure!(args.peek().is_none(), "多余的参数，请查看 --help");
    Ok(())
}

pub async fn run_cli(arguments: Vec<OsString>) -> Result<()> {
    let mut args = arguments.into_iter().peekable();
    let mut options = Options::default();
    let command = loop {
        let Some(command) = args.next() else {
            println!("{HELP}");
            return Ok(());
        };
        match command.to_str() {
            Some("--port") => options.port = Some(string(&mut args, "PORT")?.parse()?),
            Some("--data-dir") => options.data_dir = Some(required(&mut args, "PATH")?.into()),
            Some(command) => break command.to_owned(),
            None => bail!("无法识别命令，请查看 --help"),
        }
    };
    match command.as_str() {
        "--help" | "-h" => {
            end(&mut args)?;
            println!("{HELP}");
        }
        "--version" | "-V" => {
            end(&mut args)?;
            println!("meshshare-cli {VERSION}");
        }
        "devices" => {
            end(&mut args)?;
            let local = LocalNode::find(options.port).await?;
            json(&Devices {
                peers: local.peers().await?,
                local: local.info,
            })?;
        }
        "skill" => {
            end(&mut args)?;
            let skill = super::skill::packaged_skill()?;
            let registered = super::skill::register_current_user(&skill);
            json(
                &serde_json::json!({ "skill": skill.join("SKILL.md"), "registered": registered }),
            )?;
        }
        "grant" => {
            let project = PathBuf::from(required(&mut args, "PROJECT.json")?);
            let invite = PathBuf::from(required(&mut args, "INVITE.json")?);
            end(&mut args)?;
            let local = LocalNode::find(options.port).await?;
            grant(&options, &local, &project, &invite)?;
        }
        "revoke" => {
            let id: Uuid = string(&mut args, "WORKSPACE_ID")?.parse()?;
            end(&mut args)?;
            let local = LocalNode::find(options.port).await?;
            revoke(&options, &local, id)?;
        }
        "tasks" | "sync" | "run" | "status" | "wait" | "cancel" | "fetch" => {
            let invite = PathBuf::from(required(&mut args, "INVITE.json")?);
            let operation = RemoteCommand::parse(&command, &mut args)?;
            let local = LocalNode::find(options.port).await?;
            let remote = Remote::connect(&local, &invite).await?;
            operation.execute(&remote, &invite).await?;
        }
        _ => bail!("未知命令 {command}，请查看 --help"),
    }
    Ok(())
}

enum RemoteCommand {
    Tasks,
    Sync {
        source: PathBuf,
        exclude: Vec<String>,
    },
    Run(RunRequest),
    Status(Uuid),
    Wait(Uuid),
    Cancel(Uuid),
    Fetch {
        id: Uuid,
        name: String,
        output: PathBuf,
    },
}

impl RemoteCommand {
    fn parse(command: &str, args: &mut Arguments) -> Result<Self> {
        let operation = match command {
            "tasks" => Self::Tasks,
            "sync" => {
                let source = required(args, "SOURCE")?.into();
                let mut exclude = Vec::new();
                while let Some(flag) = args.next() {
                    ensure!(flag == "--exclude", "sync 支持 --exclude PATH");
                    exclude.push(string(args, "PATH")?);
                }
                Self::Sync { source, exclude }
            }
            "run" => {
                let task = string(args, "TASK")?;
                let revision = string(args, "REVISION")?;
                ensure!(
                    valid_name(&task) && valid_digest(&revision),
                    "任务名或源码版本无效"
                );
                let job_id = match args.next() {
                    Some(flag) => {
                        ensure!(flag == "--id", "run 支持 --id UUID");
                        string(args, "UUID")?.parse()?
                    }
                    None => Uuid::new_v4(),
                };
                Self::Run(RunRequest {
                    job_id,
                    task,
                    revision,
                })
            }
            "status" => Self::Status(string(args, "JOB_ID")?.parse()?),
            "wait" => Self::Wait(string(args, "JOB_ID")?.parse()?),
            "cancel" => Self::Cancel(string(args, "JOB_ID")?.parse()?),
            "fetch" => {
                let id = string(args, "JOB_ID")?.parse()?;
                let name = string(args, "ARTIFACT")?;
                ensure!(valid_name(&name), "产物名称无效");
                let output = required(args, "OUTPUT")?.into();
                Self::Fetch { id, name, output }
            }
            _ => bail!("未知远程命令"),
        };
        end(args)?;
        Ok(operation)
    }

    async fn execute(self, remote: &Remote, invite: &Path) -> Result<()> {
        match self {
            Self::Tasks => {
                let tasks: ProjectView = request_json(remote.request(Method::GET, "")).await?;
                json(&tasks)
            }
            Self::Sync { source, exclude } => sync::sync(remote, &source, invite, exclude).await,
            Self::Run(request) => {
                eprintln!("job_id={}", request.job_id);
                let job: JobView =
                    request_json(remote.request(Method::POST, "/jobs").json(&request)).await?;
                json(&job)
            }
            Self::Status(id) => json(&remote.status(id).await?),
            Self::Wait(id) => wait(remote, id).await,
            Self::Cancel(id) => {
                let job: JobView =
                    request_json(remote.request(Method::POST, &format!("/jobs/{id}/cancel")))
                        .await?;
                json(&job)
            }
            Self::Fetch { id, name, output } => fetch(remote, id, &name, &output).await,
        }
    }
}

async fn wait(remote: &Remote, id: Uuid) -> Result<()> {
    let mut failures = 0;
    loop {
        match remote.status(id).await {
            Ok(job) => {
                failures = 0;
                if !job.running() {
                    json(&job)?;
                    ensure!(job.succeeded(), "目标机任务未成功完成");
                    return Ok(());
                }
            }
            Err(error) if failures < 3 && retryable_status_read(&error) => failures += 1,
            Err(error) => {
                return Err(error).context(format!("无法查询任务 {id}，可用原任务 ID 重试"))
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn retryable_status_read(error: &anyhow::Error) -> bool {
    error.is::<tokio::time::error::Elapsed>()
        || error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
            error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
        })
        || error.downcast_ref::<Rejected>().is_some_and(|error| {
            error.status.is_server_error()
                || matches!(
                    error.status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                )
        })
}

#[derive(Deserialize)]
struct DesktopIdentity {
    identifier: String,
}

#[derive(Deserialize)]
struct StoredNode {
    node_id: String,
}

fn node_data_dir(options: &Options) -> Result<PathBuf> {
    if let Some(path) = &options.data_dir {
        return Ok(path.canonicalize()?);
    }
    let desktop: DesktopIdentity = serde_json::from_str(include_str!("../../tauri.conf.json"))?;
    Ok(dirs::data_dir()
        .context("找不到系统应用数据目录")?
        .join(desktop.identifier))
}

#[derive(Serialize)]
struct GrantResult {
    workspace_id: Uuid,
    node_id: String,
    invite: PathBuf,
}

fn matched_data_dir(options: &Options, local: &LocalNode) -> Result<PathBuf> {
    let data_dir = node_data_dir(options)?;
    let stored: StoredNode = read_optional_json(&data_dir.join("node.json"), MAX_CONFIG_BYTES)?
        .context("找不到本机节点状态，请确认 --data-dir")?;
    ensure!(
        stored.node_id == local.info.node_id,
        "数据目录与所选本机节点身份不一致"
    );
    Ok(data_dir)
}

fn grant(options: &Options, local: &LocalNode, profile: &Path, output: &Path) -> Result<()> {
    let project: Project = read_optional_json(profile, MAX_CONFIG_BYTES)?
        .with_context(|| format!("任务配置文件不存在：{}", profile.display()))?;
    project.validate()?;
    let data_dir = matched_data_dir(options, local)?;
    let root = agent_root(&data_dir);
    fs::create_dir_all(&root)?;
    let workspace = tempfile::Builder::new()
        .prefix(".grant-")
        .tempdir_in(&root)?;
    let workspace_id = Uuid::new_v4();
    let invite = Invite {
        version: CLI_VERSION,
        node_id: local.info.node_id.clone(),
        workspace_id,
        addresses: local
            .info
            .mobile_addresses
            .iter()
            .map(|address| address.url.clone())
            .collect(),
        ca_pem: fs::read_to_string(crate::mobile_tls::ca_certificate_path(&data_dir))?,
        token: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()),
    };
    let grant = Grant {
        project,
        token_hash: sha256(invite.token.as_bytes()),
    };
    crate::fsutil::atomic_write_private(
        &workspace.path().join("grant.json"),
        &serde_json::to_vec(&grant)?,
    )?;
    let mut delivery = tempfile::NamedTempFile::new_in(parent_dir(output))?;
    serde_json::to_writer(delivery.as_file_mut(), &invite)?;
    delivery.as_file().sync_all()?;
    let destination = root.join(workspace_id.to_string());
    fs::rename(workspace.path(), &destination)?;
    if let Err(error) = delivery.persist_noclobber(output) {
        crate::fsutil::remove_file_if_exists(&destination.join("grant.json"))?;
        crate::fsutil::remove_dir_if_exists(&destination)?;
        return Err(error.error).context("保存授权文件失败");
    }
    json(&GrantResult {
        workspace_id,
        node_id: invite.node_id,
        invite: output.to_owned(),
    })
}

fn revoke(options: &Options, local: &LocalNode, id: Uuid) -> Result<()> {
    let root = agent_root(&matched_data_dir(options, local)?).join(id.to_string());
    crate::fsutil::remove_file_if_exists(&root.join("grant.json"))?;
    json(&serde_json::json!({ "workspace_id": id, "revoked": true }))
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

async fn fetch(remote: &Remote, id: Uuid, name: &str, output: &Path) -> Result<()> {
    let mut response = tokio::time::timeout(IO_IDLE, async {
        checked(
            remote
                .request(Method::GET, &format!("/jobs/{id}/artifacts/{name}"))
                .send()
                .await?,
        )
        .await
    })
    .await
    .context("等待产物响应超时")??;
    let size = response
        .content_length()
        .context("目标设备未提供产物大小")?;
    let temporary = tempfile::NamedTempFile::new_in(parent_dir(output))?;
    let mut file = tokio::fs::File::from_std(temporary.reopen()?);
    let mut remaining = size;
    while let Some(chunk) = tokio::time::timeout(IO_IDLE, response.chunk())
        .await
        .context("接收产物长时间没有数据")??
    {
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .context("产物字节数超过目标声明")?;
        file.write_all(&chunk).await?;
    }
    ensure!(remaining == 0, "产物下载不完整");
    file.flush().await?;
    drop(file);
    temporary
        .persist_noclobber(output)
        .map_err(|error| error.error)?;
    json(&serde_json::json!({ "job_id": id, "artifact": name, "path": output, "size": size }))
}
