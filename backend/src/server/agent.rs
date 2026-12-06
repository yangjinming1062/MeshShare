use super::{
    stream_body_to_file, ApiError, AppState, Body, ConnectInfo, HeaderValue, Json, Next,
    NodeRuntime, ReaderStream, Router, State, StatusCode,
};
use crate::agent::{
    Job, JobView, Manifest, Project, ProjectView, RunRequest, Snapshot, SyncPlan, Workspace,
    MAX_MANIFEST_BYTES,
};
use axum::extract::{DefaultBodyLimit, Path, Request};
use axum::http::{header, HeaderMap};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, RequestExt};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(crate) struct AgentTls;

#[derive(Clone)]
pub(crate) struct AgentLocalHttps(pub(crate) u16);

#[derive(Clone)]
struct Authorized {
    workspace: Arc<Workspace>,
    project: Arc<Project>,
}

pub(super) fn router(runtime: Arc<NodeRuntime>) -> Router<AppState> {
    Router::new()
        .route("/api/v1/agent/:workspace", get(project))
        .route(
            "/api/v1/agent/:workspace/sync",
            post(prepare).layer(DefaultBodyLimit::max(MAX_MANIFEST_BYTES)),
        )
        .route("/api/v1/agent/:workspace/sync/:revision", post(commit))
        .route(
            "/api/v1/agent/:workspace/sync/:revision/:digest",
            put(upload),
        )
        .route("/api/v1/agent/:workspace/jobs", post(run))
        .route("/api/v1/agent/:workspace/jobs/:id", get(status))
        .route("/api/v1/agent/:workspace/jobs/:id/cancel", post(cancel))
        .route(
            "/api/v1/agent/:workspace/jobs/:id/artifacts/:name",
            get(artifact),
        )
        .route_layer(from_fn_with_state(runtime, authorize))
        .route(crate::agent::LOCAL_HTTPS, get(local_https))
}

async fn local_https(
    State(state): State<AppState>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    port: Option<Extension<AgentLocalHttps>>,
    headers: HeaderMap,
) -> Result<Json<u16>, ApiError> {
    if !super::is_loopback_request(connect_info.as_ref()) || headers.contains_key(header::ORIGIN) {
        return Err(ApiError::forbidden("仅本机原生 CLI 可查询 Agent 回环端口"));
    }
    require_target(&state.runtime, &headers)?;
    let Extension(AgentLocalHttps(port)) =
        port.ok_or_else(|| ApiError::not_found("Agent 回环 HTTPS 尚未启动"))?;
    Ok(Json(port))
}

async fn authorize(
    State(runtime): State<Arc<NodeRuntime>>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let tls = request.extensions().get::<AgentTls>().is_some();
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>();
    if !tls
        || request.headers().contains_key(header::ORIGIN)
        || !peer.is_some_and(|peer| crate::runtime::is_allowed_peer_address(peer.0.ip()))
    {
        return Err(ApiError::forbidden(
            "Agent 接口仅接收可信网络上的原生 HTTPS 请求",
        ));
    }
    require_target(&runtime, request.headers())?;
    let Path(params) = request
        .extract_parts::<Path<HashMap<String, String>>>()
        .await
        .map_err(|_| ApiError::bad_request("无效的 Agent 请求路径"))?;
    let id = params
        .get("workspace")
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| ApiError::bad_request("无效的工作区标识"))?;
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(deny_grant)?;
    let (workspace, project) = runtime
        .agent
        .authorize(id, token)
        .map_err(storage_error)?
        .ok_or_else(deny_grant)?;
    request.extensions_mut().insert(Authorized {
        workspace,
        project: Arc::new(project),
    });
    Ok(next.run(request).await)
}

fn require_target(runtime: &NodeRuntime, headers: &HeaderMap) -> Result<(), ApiError> {
    if headers
        .get(crate::model::TARGET_HEADER)
        .is_some_and(|header| header.as_bytes() == runtime.node_id().as_bytes())
    {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::MISDIRECTED_REQUEST,
        "请求缺少匹配的目标节点标识",
    ))
}

fn deny_grant() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "工作区授权缺失、无效或已撤销")
}

fn storage_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Agent 工作区操作失败：{error}");
    ApiError::internal("工作区存储操作失败，请检查目标节点日志")
}

fn workspace_busy() -> ApiError {
    ApiError::conflict("工作区正在同步或准备任务，请稍候再查")
}

async fn project(Extension(auth): Extension<Authorized>) -> Json<ProjectView> {
    Json(auth.project.view())
}

async fn prepare(
    Extension(auth): Extension<Authorized>,
    Json(manifest): Json<Manifest>,
) -> Result<Json<SyncPlan>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let snapshot =
            Snapshot::new(manifest).map_err(|error| ApiError::bad_request(error.to_string()))?;
        let mut syncing = auth.workspace.try_sync().ok_or_else(workspace_busy)?;
        auth.workspace
            .prepare(&mut syncing, snapshot)
            .map(Json)
            .map_err(storage_error)
    })
    .await
    .map_err(storage_error)?
}

async fn upload(
    Extension(auth): Extension<Authorized>,
    Path((_, revision, digest)): Path<(Uuid, String, String)>,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let workspace = auth.workspace;
    let sync = workspace.try_sync().ok_or_else(workspace_busy)?;
    let size = sync
        .blob_size(&revision, &digest)
        .ok_or_else(|| ApiError::conflict("该文件不属于当前同步清单，请重新同步此版本"))?;
    if workspace.has_blob(&digest, size).map_err(storage_error)? {
        return Ok(StatusCode::NO_CONTENT);
    }
    let directory = workspace.blobs_path();
    let temp = tempfile::Builder::new()
        .prefix(".upload-")
        .tempfile_in(&directory)
        .map_err(storage_error)?;
    let file = tokio::fs::File::from_std(temp.reopen().map_err(storage_error)?);
    let stream = stream_body_to_file(body, file, size, &directory, |_| Ok(()));
    let (total, actual_digest) = tokio::select! {
        result = stream => result?,
        _ = workspace.revoked() => return Err(deny_grant()),
        _ = workspace.stopping.cancelled() => return Err(deny_grant()),
    };
    if total != size || actual_digest != digest {
        return Err(ApiError::conflict("上传内容与源码清单不一致，请重新同步"));
    }
    let destination = workspace.blob_path(&digest);
    tokio::task::spawn_blocking(move || {
        let _sync = sync;
        temp.as_file().sync_all().map_err(storage_error)?;
        temp.persist(destination).map_err(storage_error)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(storage_error)?
}

async fn commit(
    Extension(auth): Extension<Authorized>,
    Path((_, revision)): Path<(Uuid, String)>,
) -> Result<Json<SyncPlan>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut sync = auth.workspace.try_sync().ok_or_else(workspace_busy)?;
        let plan = auth
            .workspace
            .commit(&mut sync, &revision)
            .map_err(storage_error)?
            .ok_or_else(|| ApiError::conflict("同步清单已过期，请重新同步"))?;
        if !plan.missing.is_empty() {
            return Err(ApiError::conflict("同步仍缺少文件，请重新同步"));
        }
        Ok(Json(plan))
    })
    .await
    .map_err(storage_error)?
}

async fn run(
    State(state): State<AppState>,
    Extension(auth): Extension<Authorized>,
    Json(request): Json<RunRequest>,
) -> Result<(StatusCode, Json<JobView>), ApiError> {
    tokio::task::spawn_blocking(move || {
        let workspace = auth.workspace;
        let task = auth
            .project
            .task(&request.task)
            .ok_or_else(|| ApiError::not_found("目标工作区未授权该任务"))?;
        let mut jobs = workspace.jobs.lock();
        if let Some(job) = jobs.iter().find(|job| job.id == request.job_id) {
            if !job.matches(&request) {
                return Err(ApiError::conflict("任务 ID 已用于不同的请求"));
            }
            return Ok((StatusCode::OK, Json(job.view())));
        }
        if jobs.iter().any(|job| job.running()) {
            return Err(ApiError::conflict("该工作区已有运行中的任务"));
        }
        let sync = workspace.try_sync().ok_or_else(workspace_busy)?;
        let snapshot = workspace
            .current()
            .map_err(storage_error)?
            .filter(|snapshot| snapshot.revision == request.revision)
            .ok_or_else(|| ApiError::conflict("目标工作区尚未同步到请求的版本"))?;
        if workspace.stopping.is_cancelled() || !workspace.grant_path().is_file() {
            return Err(deny_grant());
        }
        let activity = state
            .runtime
            .reserve_terminal()
            .map_err(|error| ApiError::conflict(error.to_string()))?;
        let job = Arc::new(Job::new(
            request,
            task,
            workspace.new_run_directory().map_err(storage_error)?,
            workspace.stopping.child_token(),
        ));
        let view = job.view();
        let evicted = Workspace::remember_job(&mut jobs, job.clone());
        drop(jobs);
        tokio::spawn(async move {
            let _activity = activity;
            job.execute(workspace, snapshot, sync).await;
        });
        drop(evicted);
        Ok((StatusCode::ACCEPTED, Json(view)))
    })
    .await
    .map_err(storage_error)?
}

fn lookup(workspace: &Workspace, id: Uuid) -> Result<Arc<Job>, ApiError> {
    workspace
        .find_job(id)
        .ok_or_else(|| ApiError::not_found("该任务不存在或已过期"))
}

async fn status(
    Extension(auth): Extension<Authorized>,
    Path((_, id)): Path<(Uuid, Uuid)>,
) -> Result<Json<JobView>, ApiError> {
    Ok(Json(lookup(&auth.workspace, id)?.view()))
}

async fn cancel(
    Extension(auth): Extension<Authorized>,
    Path((_, id)): Path<(Uuid, Uuid)>,
) -> Result<Json<JobView>, ApiError> {
    let job = lookup(&auth.workspace, id)?;
    if job.running() {
        job.cancel.cancel();
    }
    Ok(Json(job.view()))
}

async fn artifact(
    Extension(auth): Extension<Authorized>,
    Path((_, id, name)): Path<(Uuid, Uuid, String)>,
) -> Result<Response, ApiError> {
    let job = lookup(&auth.workspace, id)?;
    let (job, file, size) = tokio::task::spawn_blocking(move || {
        let (file, size) = job
            .artifact(&name)
            .ok_or_else(|| ApiError::not_found("该任务没有可下载的同名产物"))?;
        Ok::<_, ApiError>((job, file, size))
    })
    .await
    .map_err(storage_error)??;
    let file = tokio::fs::File::from_std(file);
    let stream = ReaderStream::new(file).map(move |chunk| {
        let _keep_job = &job;
        chunk
    });
    let length = HeaderValue::from(size);
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (header::CONTENT_LENGTH, length),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}
