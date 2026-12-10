use super::*;
use reqwest::{Client, Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

struct Fixture {
    directory: tempfile::TempDir,
    node: Arc<NodeRuntime>,
    id: Uuid,
    token: String,
    client: Client,
    clear: String,
    secure: String,
    servers: [JoinHandle<()>; 2],
}

impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let cleartext = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = cleartext.local_addr().unwrap().port();
        let clear = format!("http://{}", cleartext.local_addr().unwrap());
        let secure = format!("https://{}", tls.local_addr().unwrap());
        let node = NodeRuntime::new(directory.path().into(), port, "0.0.0".into()).unwrap();
        let https_port = tls.local_addr().unwrap().port();
        let id = Uuid::new_v4();
        let token = "a".repeat(43);
        let root = directory.path().join("agent").join(id.to_string());
        std::fs::create_dir_all(&root).unwrap();
        crate::fsutil::atomic_write_json(
            &root.join("grant.json"),
            &json!({
                "project": project(),
                "token_hash": hash(token.as_bytes())
            }),
        )
        .unwrap();
        let ca = crate::mobile_tls::MobileCa::load(directory.path()).unwrap();
        let (certificate, key) = ca.issue(&[std::net::Ipv4Addr::LOCALHOST]).unwrap();
        let config = axum_server::tls_rustls::RustlsConfig::from_pem(certificate, key)
            .await
            .unwrap();
        let client = crate::runtime::node_http_client()
            .tls_built_in_root_certs(false)
            .add_root_certificate(
                reqwest::Certificate::from_pem(&std::fs::read(ca.certificate_path).unwrap())
                    .unwrap(),
            )
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let routes = crate::server::router(node.clone(), PathBuf::new())
            .layer(Extension(AgentLocalHttps(https_port)));
        let desktop_routes = routes.clone().layer(Extension(AgentTls));
        let servers = [
            tokio::spawn(async move {
                axum::serve(
                    cleartext,
                    routes.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                .unwrap();
            }),
            tokio::spawn(async move {
                axum_server::from_tcp_rustls(tls.into_std().unwrap(), config)
                    .unwrap()
                    .serve(desktop_routes.into_make_service_with_connect_info::<SocketAddr>())
                    .await
                    .unwrap();
            }),
        ];
        Self {
            directory,
            node,
            id,
            token,
            client,
            clear,
            secure,
            servers,
        }
    }

    fn url(&self, base: &str, suffix: &str) -> String {
        format!("{base}{}/{}{suffix}", crate::agent::API, self.id)
    }

    fn request(&self, method: Method, suffix: &str) -> RequestBuilder {
        self.client
            .request(method, self.url(&self.secure, suffix))
            .header(crate::model::TARGET_HEADER, self.node.node_id())
            .bearer_auth(&self.token)
    }

    fn workspace(&self) -> PathBuf {
        self.directory
            .path()
            .join("agent")
            .join(self.id.to_string())
    }

    async fn plan(&self, manifest: &Value) -> SyncPlan {
        response_json(self.request(Method::POST, "/sync").json(manifest)).await
    }

    fn upload(&self, revision: &str, bytes: Vec<u8>) -> RequestBuilder {
        self.request(Method::PUT, &format!("/sync/{revision}"))
            .body(bytes)
    }

    fn commit(&self, revision: &str) -> RequestBuilder {
        self.request(Method::POST, &format!("/sync/{revision}"))
    }

    async fn sync(&self, revision: &str, contents: &[u8]) {
        assert_status(
            self.upload(revision, frame(contents)),
            StatusCode::NO_CONTENT,
        )
        .await;
        assert_status(self.commit(revision), StatusCode::OK).await;
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for server in &self.servers {
            server.abort();
        }
    }
}

async fn send(request: RequestBuilder) -> Response {
    request.send().await.unwrap()
}

async fn assert_status(request: RequestBuilder, expected: StatusCode) {
    let response = send(request).await;
    assert_eq!(
        response.status(),
        expected,
        "{}",
        response.text().await.unwrap()
    );
}

async fn response_json<T: DeserializeOwned>(request: RequestBuilder) -> T {
    send(request)
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn item(path: &str, bytes: &[u8]) -> Value {
    json!({ "path": path, "size": bytes.len(), "digest": hash(bytes), "executable": false })
}

fn frame(body: &[u8]) -> Vec<u8> {
    [hash(body).as_bytes(), body].concat()
}

#[tokio::test]
#[ignore = "benchmark using a fixed Git checkout in MESHSHARE_AGENT_BENCH_SOURCE"]
async fn workspace_sync_benchmark() {
    let source = PathBuf::from(std::env::var_os("MESHSHARE_AGENT_BENCH_SOURCE").unwrap());
    let output = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(&source)
        .output()
        .unwrap();
    assert!(output.status.success());
    let paths = std::str::from_utf8(&output.stdout).unwrap();
    let mut manifest = Vec::new();
    let mut contents = std::collections::BTreeMap::new();
    for path in paths.split_terminator('\0') {
        let bytes = std::fs::read(source.join(path)).unwrap();
        let entry = item(path, &bytes);
        contents
            .entry(entry["digest"].as_str().unwrap().to_owned())
            .or_insert(bytes);
        manifest.push(entry);
    }
    let count = manifest.len();
    let manifest = json!({"files": manifest});
    let bytes = contents.values().map(Vec::len).sum::<usize>();
    let wire: Vec<_> = contents
        .into_iter()
        .flat_map(|(digest, bytes)| digest.into_bytes().into_iter().chain(bytes))
        .collect();
    let mut samples = Vec::new();
    for _ in 0..7 {
        let fixture = Fixture::new().await;
        let mut start = std::time::Instant::now();
        let plan = fixture.plan(&manifest).await;
        let prepare = start.elapsed();
        start = std::time::Instant::now();
        assert_status(
            fixture.upload(&plan.revision, wire.clone()),
            StatusCode::NO_CONTENT,
        )
        .await;
        let upload = start.elapsed();
        start = std::time::Instant::now();
        assert_status(fixture.commit(&plan.revision), StatusCode::OK).await;
        let commit = start.elapsed();
        start = std::time::Instant::now();
        assert!(fixture.plan(&manifest).await.missing.is_empty());
        samples.push((prepare, upload, commit, start.elapsed()));
    }
    eprintln!("{count} files, {bytes} unique bytes, cold prepare/upload/commit and warm prepare:\n{samples:#?}");
}

fn project() -> Value {
    let tasks = if cfg!(windows) {
        let shell = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:/Windows"))
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        json!({
            "verify": { "program": shell, "args": ["-NoProfile", "-NonInteractive", "-Command",
                "Copy-Item input.txt result.txt; [Console]::WriteLine('verified')"],
                "artifacts": {"result": "result.txt"} },
            "slow": { "program": shell, "args": ["-NoProfile", "-NonInteractive", "-Command",
                "[Console]::WriteLine('ready'); Start-Sleep 30"] }
        })
    } else {
        json!({
            "verify": { "program": "/bin/sh", "args": ["-c", "cp input.txt result.txt && echo verified"],
                "artifacts": {"result": "result.txt"} },
            "slow": { "program": "/bin/sh", "args": ["-c", "echo ready; sleep 30"] }
        })
    };
    json!({ "name": "temporary project", "tasks": tasks })
}

#[tokio::test]
async fn workspace_requires_tls_target_and_its_own_grant() {
    let fixture = Fixture::new().await;
    let clear = fixture
        .client
        .get(fixture.url(&fixture.clear, ""))
        .header(crate::model::TARGET_HEADER, fixture.node.node_id())
        .bearer_auth(&fixture.token);
    let browser = fixture
        .request(Method::GET, "")
        .header(header::ORIGIN, "http://localhost");
    let no_target = fixture
        .client
        .get(fixture.url(&fixture.secure, ""))
        .bearer_auth(&fixture.token);
    let wrong_grant = fixture
        .client
        .get(fixture.url(&fixture.secure, ""))
        .header(crate::model::TARGET_HEADER, fixture.node.node_id())
        .bearer_auth("b".repeat(43));
    for (request, status) in [
        (clear, StatusCode::FORBIDDEN),
        (browser, StatusCode::FORBIDDEN),
        (no_target, StatusCode::MISDIRECTED_REQUEST),
        (wrong_grant, StatusCode::UNAUTHORIZED),
        (fixture.request(Method::GET, ""), StatusCode::OK),
    ] {
        assert_status(request, status).await;
    }
    std::fs::remove_file(fixture.workspace().join("grant.json")).unwrap();
    assert_status(fixture.request(Method::GET, ""), StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
async fn sync_is_resumable_and_commits_only_verified_portable_paths() {
    let fixture = Fixture::new().await;
    let body = b"source code";
    let digest = hash(body);
    for paths in [
        vec![item("../outside", body)],
        vec![item("game/aux.txt", body)],
        vec![item("Game/first.txt", body), item("game/second.txt", body)],
        vec![item("game", body), item("game/file.txt", body)],
    ] {
        assert_status(
            fixture
                .request(Method::POST, "/sync")
                .json(&json!({ "files": paths })),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }

    let manifest = json!({ "files": [item("first.txt", body)] });
    let plan = fixture.plan(&manifest).await;
    assert_eq!(plan.missing.as_slice(), std::slice::from_ref(&digest));
    assert_status(fixture.commit(&plan.revision), StatusCode::CONFLICT).await;
    assert!(!fixture.workspace().join("current.json").exists());
    assert_status(
        fixture.upload(&plan.revision, [digest.as_bytes(), b"wrong bytes"].concat()),
        StatusCode::CONFLICT,
    )
    .await;
    assert_status(
        fixture.upload(&plan.revision, frame(body)),
        StatusCode::NO_CONTENT,
    )
    .await;
    let same = fixture.plan(&manifest).await;
    assert_eq!(plan.revision, same.revision);
    assert!(same.missing.is_empty());
    assert_status(fixture.commit(&plan.revision), StatusCode::OK).await;

    let renamed = fixture
        .plan(&json!({ "files": [item("renamed.txt", body)] }))
        .await;
    assert_ne!(renamed.revision, plan.revision);
    assert!(renamed.missing.is_empty());
    assert_status(fixture.commit(&renamed.revision), StatusCode::OK).await;
    let old_job = fixture.request(Method::POST, "/jobs").json(&RunRequest {
        job_id: Uuid::new_v4(),
        revision: plan.revision,
        task: "verify".into(),
    });
    assert_status(old_job, StatusCode::CONFLICT).await;
    let current: Value =
        serde_json::from_slice(&std::fs::read(fixture.workspace().join("current.json")).unwrap())
            .unwrap();
    assert_eq!(current["files"][0]["path"], "renamed.txt");
}

#[tokio::test]
async fn tasks_use_the_committed_source_and_return_evidence_or_cancellation() {
    let fixture = Fixture::new().await;
    let body = b"uncommitted working content";
    let plan = fixture
        .plan(&json!({ "files": [item("input.txt", body)] }))
        .await;
    fixture.sync(&plan.revision, body).await;
    let request = RunRequest {
        job_id: Uuid::new_v4(),
        revision: plan.revision.clone(),
        task: "verify".into(),
    };
    let status_route = format!("/jobs/{}", request.job_id);
    for status in [StatusCode::ACCEPTED, StatusCode::OK] {
        assert_status(
            fixture.request(Method::POST, "/jobs").json(&request),
            status,
        )
        .await;
    }
    let completed = wait_for(&fixture, &status_route, |status| {
        status["state"] != "running"
    })
    .await;
    assert_eq!(completed["state"], "succeeded", "{completed}");
    assert_eq!(completed["exit_code"], 0);
    assert!(completed["stdout"].as_str().unwrap().contains("verified"));
    let artifact = send(fixture.request(Method::GET, &format!("{status_route}/artifacts/result")))
        .await
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(artifact.as_ref(), body);
    assert_status(
        fixture.request(Method::GET, &format!("{status_route}/artifacts/input")),
        StatusCode::NOT_FOUND,
    )
    .await;

    let slow = RunRequest {
        job_id: Uuid::new_v4(),
        revision: plan.revision,
        task: "slow".into(),
    };
    let status_route = format!("/jobs/{}", slow.job_id);
    assert_status(
        fixture.request(Method::POST, "/jobs").json(&slow),
        StatusCode::ACCEPTED,
    )
    .await;
    wait_for(&fixture, &status_route, |status| {
        status["stdout"]
            .as_str()
            .is_some_and(|log| log.contains("ready"))
    })
    .await;
    assert_status(
        fixture.request(Method::POST, &format!("{status_route}/cancel")),
        StatusCode::OK,
    )
    .await;
    let cancelled = wait_for(&fixture, &status_route, |status| {
        status["state"] != "running"
    })
    .await;
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
}

async fn receipt(fixture: &Fixture, revision: &str) -> Value {
    let job_id = Uuid::new_v4();
    let request = fixture.request(Method::POST, "/jobs").json(&RunRequest {
        job_id,
        revision: revision.into(),
        task: "verify".into(),
    });
    assert_status(request, StatusCode::ACCEPTED).await;
    wait_for(fixture, &format!("/jobs/{job_id}"), |view| {
        view["state"] != "running"
    })
    .await
}

#[tokio::test]
async fn interrupted_batch_keeps_verified_blobs_and_competing_plans() {
    use tokio_util::bytes::Bytes;
    let fixture = Fixture::new().await;
    let first = b"first contents";
    let second = b"second contents";
    let manifest = json!({ "files": [item("first.txt", first), item("second.txt", second)] });
    let version = fixture.plan(&manifest).await;
    let route = format!("/sync/{}", version.revision);
    let (release, pause) = tokio::sync::oneshot::channel();
    let data = futures_util::stream::iter([Ok::<_, io::Error>(Bytes::from(frame(first)))]).chain(
        futures_util::stream::once(async move {
            pause.await.map_err(io::Error::other)?;
            Ok(Bytes::from(
                [hash(second).as_bytes(), &second[..1]].concat(),
            ))
        }),
    );
    let upload = fixture.request(Method::PUT, &route);
    let upload = tokio::spawn(async move {
        upload
            .body(reqwest::Body::wrap_stream(data))
            .send()
            .await
            .unwrap()
    });
    let published = fixture.workspace().join("blobs").join(hash(first));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !published.is_file() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first full frame should commit while the next frame is paused");
    let competing = fixture
        .plan(&json!({"files":[item("renamed.txt", first)]}))
        .await;
    assert_ne!(version.revision, competing.revision);
    assert!(competing.missing.is_empty());
    release.send(()).unwrap();
    assert_eq!(upload.await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(fixture.plan(&manifest).await.missing, vec![hash(second)]);
    std::fs::File::options()
        .write(true)
        .open(&published)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(946_684_800))
        .unwrap();
    let published_at = published.metadata().unwrap().modified().unwrap();
    let wrong_contents = [hash(first).as_bytes(), &second[..first.len()]].concat();
    assert_status(
        fixture.upload(&version.revision, wrong_contents),
        StatusCode::CONFLICT,
    )
    .await;
    assert_status(
        fixture.upload(&version.revision, [frame(first), frame(second)].concat()),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(
        published.metadata().unwrap().modified().unwrap(),
        published_at
    );
    for revision in [&version.revision, &competing.revision] {
        assert_status(fixture.commit(revision), StatusCode::OK).await;
    }
}

#[tokio::test]
async fn concurrent_batches_wait_for_the_same_blob_writer() {
    use futures_util::{poll, stream};
    use tokio::sync::oneshot;
    use tokio_util::bytes::Bytes;

    let fixture = Fixture::new().await;
    let contents = b"shared contents";
    let digest = hash(contents);
    let first = fixture
        .plan(&json!({"files":[item("first.txt", contents)]}))
        .await;
    let second = fixture
        .plan(&json!({"files":[item("second.txt", contents)]}))
        .await;
    assert_eq!(first.missing.as_slice(), std::slice::from_ref(&digest));
    assert_eq!(second.missing.as_slice(), std::slice::from_ref(&digest));
    let (workspace, _) = fixture
        .node
        .agent
        .authorize(fixture.id, &fixture.token)
        .unwrap()
        .unwrap();
    let first = workspace.upload_plan(&first.revision).unwrap();
    let second = workspace.upload_plan(&second.revision).unwrap();
    let (staged, staging) = oneshot::channel();
    let (release, pause) = oneshot::channel();
    let data = stream::iter([Ok::<_, io::Error>(Bytes::from(digest.clone()))]).chain(stream::once(
        async move {
            staged.send(()).unwrap();
            pause.await.unwrap();
            Ok(Bytes::from_static(contents))
        },
    ));
    let first = tokio::spawn({
        let workspace = workspace.clone();
        async move { receive_blobs(&workspace, &first, Body::from_stream(data)).await }
    });
    tokio::time::timeout(Duration::from_secs(2), staging)
        .await
        .unwrap()
        .unwrap();

    let writer = workspace.blob_writer_lock(&digest);
    let active = Arc::strong_count(&writer);
    {
        let mut cancelled = std::pin::pin!(receive_blobs(
            &workspace,
            &second,
            Body::from(frame(contents)),
        ));
        assert!(poll!(cancelled.as_mut()).is_pending());
        assert_eq!(Arc::strong_count(&writer), active + 1);
    }
    assert_eq!(Arc::strong_count(&writer), active);
    let mut waiting = std::pin::pin!(receive_blobs(
        &workspace,
        &second,
        Body::from(frame(contents)),
    ));
    assert!(poll!(waiting.as_mut()).is_pending());
    assert_eq!(Arc::strong_count(&writer), active + 1);
    assert!(!workspace.blob_path(&digest).exists());

    release.send(()).unwrap();
    assert_eq!(first.await.unwrap().unwrap(), StatusCode::NO_CONTENT);
    assert_eq!(waiting.await.unwrap(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read(workspace.blob_path(&digest)).unwrap(),
        contents
    );
}

#[tokio::test]
async fn sync_recovers_concurrent_fragmented_uploads_after_disconnect() {
    use futures_util::stream;
    use tokio_util::bytes::Bytes;

    let fixture = Fixture::new().await;
    let large: Vec<_> = (0..(3 * 128 * 1024)).map(|n| (n % 251) as u8).collect();
    let manifest = |first, second| json!({ "files": [item(first, b""), item(second, &large)] });
    let first = fixture.plan(&manifest("a", "b")).await;
    let second = fixture.plan(&manifest("c", "d")).await;
    let wire = [frame(b""), frame(&large)].concat();
    let send = |revision: &str, data: Vec<u8>| {
        let data = stream::unfold((Bytes::from(data), 0), |(mut bytes, n)| async move {
            if bytes.is_empty() {
                return None;
            }
            let len = [1, 23, 39, 16_381, 4_093][n % 5].min(bytes.len());
            if n % 7 == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            Some((Ok::<_, io::Error>(bytes.split_to(len)), (bytes, n + 1)))
        });
        fixture
            .request(Method::PUT, &format!("/sync/{revision}"))
            .body(reqwest::Body::wrap_stream(data))
    };
    tokio::join!(
        assert_status(
            send(&first.revision, wire[..521].to_vec()),
            StatusCode::BAD_REQUEST
        ),
        assert_status(send(&second.revision, wire), StatusCode::NO_CONTENT),
    );
    assert!(fixture.plan(&manifest("a", "b")).await.missing.is_empty());
    for revision in [&first.revision, &second.revision] {
        assert_status(fixture.commit(revision), StatusCode::OK).await;
    }
    assert_eq!(
        std::fs::read(fixture.workspace().join("blobs").join(hash(&large))).unwrap(),
        large
    );
    assert_eq!(
        std::fs::read_dir(fixture.workspace().join("blobs"))
            .unwrap()
            .count(),
        2
    );
}

#[tokio::test]
async fn damaged_blob_cannot_start_a_task_and_is_requested_again() {
    let fixture = Fixture::new().await;
    let original = b"test contents";
    let damaged = b"lost contents";
    assert_eq!(original.len(), damaged.len());
    let manifest = json!({"files":[item("input.txt", original)]});
    let version = fixture.plan(&manifest).await;
    fixture.sync(&version.revision, original).await;
    std::fs::write(
        fixture.workspace().join("blobs").join(hash(original)),
        damaged,
    )
    .unwrap();
    let failed = receipt(&fixture, &version.revision).await;
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("input.txt"));
    assert_eq!(fixture.plan(&manifest).await.missing, vec![hash(original)]);
    fixture.sync(&version.revision, original).await;
    assert_eq!(
        receipt(&fixture, &version.revision).await["state"],
        "succeeded"
    );
}

#[tokio::test]
async fn missing_required_artifact_is_reported_even_with_exit_zero() {
    let fixture = Fixture::new().await;
    let mut profile = project();
    profile["tasks"]["verify"]["artifacts"]["result"] = json!("missing.txt");
    crate::fsutil::atomic_write_json(
        &fixture.workspace().join("grant.json"),
        &json!({"project": profile, "token_hash": hash(fixture.token.as_bytes())}),
    )
    .unwrap();
    let original = b"fixture contents";
    let version = fixture
        .plan(&json!({"files":[item("input.txt", original)]}))
        .await;
    fixture.sync(&version.revision, original).await;
    let failed = receipt(&fixture, &version.revision).await;
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["exit_code"], 0);
    assert!(failed["artifact_errors"]["result"]
        .as_str()
        .unwrap()
        .contains("missing.txt"));
}

async fn wait_for(fixture: &Fixture, route: &str, matches: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let view = response_json(fixture.request(Method::GET, route)).await;
            if matches(&view) {
                return view;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("等待本机验收任务超时")
}

#[tokio::test]
#[ignore = "set MESHSHARE_AGENT_TEST_CLI to a built CLI executable"]
async fn installed_cli_synchronizes_a_dirty_git_tree_and_fetches_the_result() {
    let binary = PathBuf::from(std::env::var_os("MESHSHARE_AGENT_TEST_CLI").unwrap());
    let fixture = Fixture::new().await;
    let directory = fixture.directory.path();
    let source = directory.join("source with space");
    std::fs::create_dir(&source).unwrap();
    let config = directory.join("project.json");
    let invite = directory.join("invite.json");
    let artifact = directory.join("result.txt");
    let profile = project();
    #[cfg(windows)]
    let profile = {
        let mut profile = profile;
        profile["tasks"]["verify"]["args"][3] = json!(
            r#"
            $compiler = Join-Path $env:SystemRoot 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
            & $compiler /nologo /out:probe.exe Probe.cs
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            & .\probe.exe
            exit $LASTEXITCODE
        "#
        );
        std::fs::write(
            source.join("Probe.cs"),
            r#"
            using System.IO;
            class Probe {
                static void Main() { File.Copy("input.txt", "result.txt"); }
            }
        "#,
        )
        .unwrap();
        profile
    };
    std::fs::write(&config, serde_json::to_vec(&profile).unwrap()).unwrap();
    std::fs::write(source.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(source.join("ignored.txt"), "excluded").unwrap();
    std::fs::write(source.join("input.txt"), "staged version").unwrap();
    for arguments in [
        &["init", "-q"][..],
        &["add", "input.txt"][..],
        &["update-index", "--chmod=+x", "input.txt"][..],
    ] {
        let status = std::process::Command::new("git")
            .current_dir(&source)
            .args(arguments)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let port = fixture.node.node_info().port.to_string();
    let cli = |args: Vec<&str>| {
        let mut command = tokio::process::Command::new(&binary);
        command
            .args(["--port", &port, "--data-dir"])
            .arg(directory)
            .args(args);
        async move {
            let result = command.output().await.unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            serde_json::from_slice::<Value>(&result.stdout).unwrap()
        }
    };
    let devices = cli(vec!["devices"]).await;
    assert_eq!(devices["local"]["node_id"], fixture.node.node_id());
    assert_eq!(devices["local"]["mobile_addresses"], json!([]));
    let grant = cli(vec![
        "grant",
        config.to_str().unwrap(),
        invite.to_str().unwrap(),
    ])
    .await;
    let workspace_id = grant["workspace_id"].as_str().unwrap();
    let invite = invite.to_str().unwrap();
    assert_eq!(cli(vec!["tasks", invite]).await["tasks"][1], "verify");
    let first = cli(vec!["sync", invite, source.to_str().unwrap()]).await;
    #[cfg(windows)]
    {
        let manifest = directory
            .join("agent")
            .join(workspace_id)
            .join("current.json");
        let manifest: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
        let input = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == "input.txt")
            .unwrap();
        assert_eq!(input["executable"], true);
    }
    assert!(directory.join("agent").join(workspace_id).is_dir());
    std::fs::write(source.join("input.txt"), "uncommitted version").unwrap();
    let updated = cli(vec!["sync", invite, source.to_str().unwrap()]).await;
    assert_ne!(first["revision"], updated["revision"]);
    assert_eq!(updated["uploaded_blobs"], 1);
    let task = cli(vec![
        "run",
        invite,
        "verify",
        updated["revision"].as_str().unwrap(),
    ])
    .await;
    let id = task["job_id"].as_str().unwrap();
    let result = cli(vec!["wait", invite, id]).await;
    assert_eq!(result["exit_code"], 0, "{result}");
    cli(vec![
        "fetch",
        invite,
        id,
        "result",
        artifact.to_str().unwrap(),
    ])
    .await;
    assert_eq!(
        std::fs::read_to_string(artifact).unwrap(),
        "uncommitted version"
    );
    fixture.servers[0].abort();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !fixture.servers[0].is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_status(fixture.request(Method::GET, ""), StatusCode::OK).await;
    let orphaned = tokio::process::Command::new(&binary)
        .args(["--port", &port, "tasks", invite])
        .output()
        .await
        .unwrap();
    assert!(!orphaned.status.success());
    assert!(String::from_utf8_lossy(&orphaned.stderr).contains("本机 MeshShare 节点"));
}
