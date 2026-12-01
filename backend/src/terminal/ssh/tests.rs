mod liveness;

use super::*;
use crate::runtime::{NodeRuntime, PeerEndpointSource};
use crate::terminal::{Input, Output, SessionIo};
use std::fs;
use std::net::SocketAddr;
use tokio::io::AsyncReadExt;

fn remote_source() -> SocketAddr {
    let local = crate::runtime::bind_addresses();
    let ip = (1..=254)
        .map(|last| std::net::Ipv4Addr::new(192, 168, 217, last))
        .find(|ip| !local.contains(ip))
        .unwrap();
    SocketAddr::from((ip, 45123))
}

async fn wait_for_peer(node: &NodeRuntime, peer: &NodeRuntime, offers_host: bool) {
    let id = peer.node_id();
    let client = peer.ssh.client_fingerprint();
    let host = if offers_host {
        peer.ssh.host_fingerprint()
    } else {
        None
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !node
            .terminal_peer_keys(&id)
            .is_some_and(|keys| keys.client_fingerprint == client && keys.host_fingerprint == host)
            || node.peer_supports(&id, crate::model::TERMINAL_SSH_CAPABILITY) != offers_host
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both the peer channel and current terminal advertisement must be ready");
}

async fn connect_nodes(dialer: &Arc<NodeRuntime>, other: &Arc<NodeRuntime>, address: SocketAddr) {
    crate::discovery::queue_peer_connection(
        &tokio::runtime::Handle::current(),
        dialer,
        &other.node_id(),
        PeerEndpointSource::Mdns,
        vec![format!("ws://{address}/api/v1/ws")],
    );
    wait_for_peer(dialer, other, other.ssh.host_fingerprint().is_some()).await;
    wait_for_peer(other, dialer, dialer.ssh.host_fingerprint().is_some()).await;
}

async fn open_shell(source: &Arc<NodeRuntime>, target: &NodeRuntime) -> SessionIo {
    let mut session = source
        .connect_terminal(target.node_id(), 80, 25)
        .await
        .unwrap();
    #[cfg(windows)]
    crate::terminal::tests::wait_for_windows_shell(&mut session).await;
    session
        .input
        .send(Input::Resize {
            cols: 103,
            rows: 31,
        })
        .await
        .unwrap();
    expect_shell_response(&mut session).await;
    session
}

async fn serve_host(
    host: &Arc<NodeRuntime>,
    dir: &std::path::Path,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    host.node.write().port = address.port();
    // 两个节点共用测试机。只为 SSH 正向用例提供外部设备的套接字来源，WebSocket 仍走实际端口。
    let source = remote_source();
    let app =
        crate::server::router(host.clone(), dir.join("www")).layer(axum::middleware::from_fn(
            move |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
                if req.uri().path() == ROUTE {
                    req.extensions_mut()
                        .insert(axum::extract::ConnectInfo(source));
                }
                next.run(req).await
            },
        ));
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (address, task)
}

async fn expect_shell_response(session: &mut SessionIo) {
    session
        .input
        .send(Input::Data(b"echo \"MESH-PTY-$((6*7))\"\r".to_vec()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut seen = Vec::new();
        while let Some(Output::Data(bytes)) = session.output.recv().await {
            seen.extend(bytes);
            if String::from_utf8_lossy(&seen).contains("MESH-PTY-42") {
                return;
            }
        }
        panic!("shell exited before producing command result");
    })
    .await
    .expect("interactive shell output");
}

async fn wait_disconnected(session: &mut SessionIo) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = session.output.recv().await {
            if matches!(msg, Output::Exit { .. }) {
                return;
            }
        }
        panic!("lost terminal end status")
    })
    .await
    .expect("revoking terminal access must close the stream");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn desktop_and_android_can_open_terminals_on_first_hello_and_after_host_restart() {
    let dir = std::env::temp_dir().join(format!("meshshare-ssh-start-{}", uuid::Uuid::new_v4()));
    let host = NodeRuntime::new(dir.join("host"), 0, "test".into()).unwrap();
    let desktop = NodeRuntime::new(dir.join("desktop"), 0, "test".into()).unwrap();
    let phone = NodeRuntime::new_with_profile(
        dir.join("phone"),
        0,
        "test".into(),
        crate::runtime::NodeProfile::Android,
    )
    .unwrap();
    phone.node.write().platform = "android".into();
    assert!(host.ssh.host_fingerprint().is_some());
    assert_ne!(
        host.ssh.host_fingerprint(),
        Some(host.ssh.client_fingerprint())
    );
    assert!(phone.ssh.host_fingerprint().is_none());
    let (host_addr, host_task) = serve_host(&host, &dir).await;
    let (desktop_addr, desktop_task) = serve_host(&desktop, &dir).await;
    // 目标桌面主动和被动建立的节点连接都能承载终端身份。
    connect_nodes(&host, &desktop, desktop_addr).await;
    connect_nodes(&phone, &host, host_addr).await;
    let host_id = host.node_id();
    let http = crate::runtime::node_http_client()
        .http1_only()
        .build()
        .unwrap();
    let mut first = open_shell(&desktop, &host).await;
    let mut second = open_shell(&phone, &host).await;
    let mut outbound = open_shell(&host, &desktop).await;
    assert!(!host.begin_update_install());
    let mut handshake = http
        .get(format!("http://{host_addr}{ROUTE}"))
        .header("Connection", "upgrade")
        .header("Upgrade", UPGRADE)
        .header("X-MeshShare-Terminal-Target", &host_id)
        .send()
        .await
        .unwrap()
        .upgrade()
        .await
        .unwrap();
    host.stopping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    host.ssh.shutdown();
    host_task.abort();
    tokio::join!(
        wait_disconnected(&mut first),
        wait_disconnected(&mut second),
        wait_disconnected(&mut outbound)
    );
    let mut banner = Vec::new();
    // TCP EOF 和连接重置都表示旧握手已被中断。
    let _ = tokio::time::timeout(Duration::from_secs(3), handshake.read_to_end(&mut banner))
        .await
        .expect("old handshake must be closed");
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.update_has_active_work() || phone.has_peer_channel(&host_id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("shutdown must release the PTYs and the previous node channel");
    let previous = host.node_info().terminal;
    drop(host);

    let restarted = NodeRuntime::new(dir.join("host"), 0, "test".into()).unwrap();
    assert_eq!(restarted.node_id(), host_id);
    assert_ne!(
        restarted.ssh.client_fingerprint(),
        previous.client_fingerprint
    );
    assert!(restarted.ssh.host_fingerprint().is_some());
    let (new_addr, restarted_task) = serve_host(&restarted, &dir).await;
    connect_nodes(&phone, &restarted, new_addr).await;
    connect_nodes(&restarted, &desktop, desktop_addr).await;
    drop(open_shell(&restarted, &desktop).await);
    assert_ne!(restarted.ssh.host_fingerprint(), previous.host_fingerprint);
    drop(open_shell(&phone, &restarted).await);
    for node in [&restarted, &desktop, &phone] {
        node.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        node.ssh.shutdown();
    }
    restarted_task.abort();
    desktop_task.abort();
    let restored = NodeRuntime::new(dir.join("host"), 0, "test".into()).unwrap();
    assert!(restored.ssh.host_fingerprint().is_some());
    assert_ne!(
        restored.ssh.host_fingerprint(),
        restarted.ssh.host_fingerprint()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn browser_sockets_cannot_register_as_native_nodes() {
    use crate::model::WireMessage;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{client::IntoClientRequest, Message},
    };

    let dir = std::env::temp_dir().join(format!("meshshare-ssh-hello-{}", uuid::Uuid::new_v4()));
    let runtime = NodeRuntime::new(dir.clone(), 0, "test".into()).unwrap();
    let (address, server) = serve_host(&runtime, &dir).await;
    let url = format!("ws://{address}/api/v1/ws");
    let mut node = runtime.node_info();
    node.node_id = "native".into();
    let hello = Message::Text(serde_json::to_string(&WireMessage::Hello { node }).unwrap());
    let mut request = url.as_str().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Origin", "http://localhost".parse().unwrap());
    let (mut browser, _) = connect_async(request).await.unwrap();
    browser.next().await.unwrap().unwrap();
    browser.send(hello).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(2), browser.next())
        .await
        .unwrap();
    assert!(matches!(
        closed,
        None | Some(Err(_) | Ok(Message::Close(_)))
    ));
    assert!(!runtime.has_peer_channel("native"));
    server.abort();
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn authentication_requires_both_keys_from_a_registered_node_channel() {
    let dir = std::env::temp_dir().join(format!("meshshare-ssh-identity-{}", uuid::Uuid::new_v4()));
    let host = NodeRuntime::new(dir.join("host"), 0, "test".into()).unwrap();
    let caller = NodeRuntime::new(dir.join("caller"), 0, "test".into()).unwrap();
    let (addr, task) = serve_host(&host, &dir).await;
    // 发起端拥有目标通道，但目标尚未登记此发起端。
    let peer = crate::server::peer_from_hello(
        host.node_info(),
        &caller,
        Some(format!("ws://{addr}/api/v1/ws")),
    )
    .unwrap();
    let (tx, _rx) = crate::runtime::peer_channel(1);
    let _session = caller.attach_peer_session(peer, tx).unwrap();
    let connect = || caller.connect_terminal(host.node_id(), 80, 25);
    assert!(connect().await.is_err());
    let mut peer = crate::server::peer_from_hello(caller.node_info(), &host, None).unwrap();
    peer.terminal.client_fingerprint = host.ssh.client_fingerprint();
    let (tx, _rx) = crate::runtime::peer_channel(1);
    let _registered = host.attach_peer_session(peer, tx).unwrap();
    assert!(connect().await.is_err());
    host.peers
        .write()
        .get_mut(&caller.node_id())
        .unwrap()
        .terminal
        .client_fingerprint = caller.ssh.client_fingerprint();
    caller
        .peers
        .write()
        .get_mut(&host.node_id())
        .unwrap()
        .terminal
        .host_fingerprint = Some(caller.ssh.client_fingerprint());
    assert!(connect().await.is_err());
    assert!(!host.update_has_active_work());
    task.abort();
    fs::remove_dir_all(dir).unwrap();
}
