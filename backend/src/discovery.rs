use crate::model::{NodeInfo, WireMessage, PROTOCOL_VERSION};
use crate::runtime::{is_allowed_peer_address, NodeRuntime, PeerEndpoint, PeerEndpointSource};
use crate::server;
use futures_util::StreamExt;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::{BTreeSet, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::{sync::watch, time};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};
use uuid::Uuid;

#[cfg(not(target_os = "android"))]
mod tailscale;

type PeerSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const SERVICE_TYPE: &str = "_meshshare._tcp.local.";

pub fn start(runtime: Arc<NodeRuntime>) {
    #[cfg(not(target_os = "android"))]
    tokio::spawn(tailscale::discover(runtime.clone()));
    tokio::spawn(async move {
        while !runtime.stopping.load(Ordering::SeqCst) {
            let delay = match browse_mdns(&runtime).await {
                Ok(()) => Duration::from_millis(100),
                Err(error) => {
                    eprintln!("mDNS 发现失败，将重试：{error}");
                    Duration::from_secs(1)
                }
            };
            if !runtime.stopping.load(Ordering::SeqCst) {
                time::sleep(delay).await;
            }
        }
    });
}

async fn browse_mdns(runtime: &Arc<NodeRuntime>) -> mdns_sd::Result<()> {
    const WAIT: Duration = Duration::from_secs(1);
    let own_id = runtime.node_id();
    let fullname = format!("{own_id}.{SERVICE_TYPE}");
    let addresses = crate::runtime::bind_addresses();
    let generation = runtime.network_rebind_generation();
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE_TYPE);
    let mut published = None;
    if let Ok(receiver) = &receiver {
        // VPN 或 Wi-Fi 变化后，重新创建守护进程以更新接口 socket 的网络绑定。
        while !runtime.stopping.load(Ordering::SeqCst)
            && generation == runtime.network_rebind_generation()
            && addresses == crate::runtime::bind_addresses()
        {
            let node = runtime.node_info();
            let active: Vec<_> = node
                .addresses
                .iter()
                .filter_map(|address| address.address.parse().ok())
                .filter(|address| addresses.contains(address))
                .map(IpAddr::V4)
                .collect();
            if active.is_empty() {
                if published.is_some() && daemon.unregister(&fullname).is_ok() {
                    published = None;
                }
            } else {
                let advertisement = active;
                if published.as_ref() != Some(&advertisement)
                    && service_info(&node, &advertisement)
                        .and_then(|info| daemon.register(info))
                        .is_ok()
                {
                    published = Some(advertisement);
                }
            }
            match time::timeout(WAIT, receiver.recv_async()).await {
                Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                    offer_mdns_service(runtime, &own_id, &info);
                }
                Ok(Err(_)) => break,
                _ => {}
            }
        }
    }
    if published.is_some() {
        if let Ok(status) = daemon.unregister(&fullname) {
            let _ = time::timeout(WAIT, status.recv_async()).await;
        }
    }
    if let Ok(status) = daemon.shutdown() {
        let _ = time::timeout(WAIT, status.recv_async()).await;
    }
    receiver.map(|_| ())
}

/// DNS TXT 单条属性连同 `key=` 前缀最多 255 字节，超长会让 mdns-sd 编码线程 panic。
const TXT_PROPERTY_MAX_BYTES: usize = 255;

fn txt_value<'a>(key: &str, value: &'a str) -> &'a str {
    let budget = TXT_PROPERTY_MAX_BYTES.saturating_sub(key.len() + 1);
    if value.len() <= budget {
        return value;
    }
    let mut end = budget;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn service_info(node: &NodeInfo, addresses: &[IpAddr]) -> mdns_sd::Result<ServiceInfo> {
    let host = format!("{}.local.", node.node_id.replace('-', ""));
    let protocol = PROTOCOL_VERSION.to_string();
    let properties = [
        ("node_id", txt_value("node_id", &node.node_id)),
        ("node_name", txt_value("node_name", &node.node_name)),
        ("protocol", txt_value("protocol", &protocol)),
    ];
    ServiceInfo::new(
        SERVICE_TYPE,
        &node.node_id,
        &host,
        addresses,
        node.port,
        &properties[..],
    )
}

fn offer_mdns_service(runtime: &Arc<NodeRuntime>, own_id: &str, info: &ServiceInfo) {
    let Some(node_id) = info.get_property_val_str("node_id") else {
        return;
    };
    let protocol = info
        .get_property_val_str("protocol")
        .and_then(|value| value.parse::<u32>().ok());
    let port = info.get_port();
    if node_id == own_id
        || node_id.trim().is_empty()
        || node_id.len() > 256
        || protocol != Some(PROTOCOL_VERSION)
        || port == 0
    {
        return;
    }
    let addresses: BTreeSet<_> = info
        .get_addresses()
        .iter()
        .copied()
        .filter(|ip| is_allowed_peer_address(*ip))
        .collect();
    if addresses.is_empty() {
        return;
    }
    let urls = addresses
        .into_iter()
        .map(|ip| format!("ws://{}/api/v1/ws", SocketAddr::new(ip, port)))
        .collect();
    // Either peer can dial when multicast visibility is asymmetric.
    queue_peer_connection(runtime, node_id, PeerEndpointSource::Mdns, urls);
}

pub(crate) fn queue_peer_connection(
    runtime: &Arc<NodeRuntime>,
    node_id: &str,
    source: PeerEndpointSource,
    urls: Vec<String>,
) {
    if let Some(candidates) = runtime.offer_peer_endpoints(node_id, source, urls) {
        tokio::spawn(dial_peer(runtime.clone(), node_id.to_owned(), candidates));
    }
}

async fn dial_peer(
    runtime: Arc<NodeRuntime>,
    node_id: String,
    mut candidates: watch::Receiver<Vec<PeerEndpoint>>,
) {
    let mut failures = 0u32;
    let mut last_connected = None;
    let mut last_connected_mdns = None;
    loop {
        let mut endpoints = candidates.borrow_and_update().clone();
        // A new mDNS advertisement can replace a working address during an active session.
        endpoints.extend(last_connected_mdns.iter().cloned());
        if runtime.stopping.load(Ordering::SeqCst) || endpoints.is_empty() {
            if runtime.retire_peer_dialer(&node_id) {
                return;
            }
            continue;
        }
        if runtime.has_peer_channel(&node_id) {
            failures = 0;
            // An incoming session can win while discovery is in progress.
            tokio::select! {
                _ = candidates.changed() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            continue;
        }

        endpoints.sort_by_key(|endpoint| {
            (
                last_connected.as_ref() != Some(&endpoint.url),
                endpoint.source,
            )
        });
        let mut attempted = HashSet::new();
        let mut connected = false;
        for endpoint in endpoints {
            if runtime.stopping.load(Ordering::SeqCst) || runtime.has_peer_channel(&node_id) {
                break;
            }
            let is_candidate = || {
                last_connected_mdns.as_ref() == Some(&endpoint)
                    || candidates.borrow().contains(&endpoint)
            };
            if !is_candidate() || !attempted.insert(endpoint.url.clone()) {
                continue;
            }
            let config = WebSocketConfig {
                max_message_size: Some(server::MAX_PEER_MESSAGE_BYTES),
                max_frame_size: Some(server::MAX_PEER_MESSAGE_BYTES),
                ..Default::default()
            };
            let connect = connect_async_with_config(&endpoint.url, Some(config), false);
            match tokio::time::timeout(Duration::from_secs(5), connect).await {
                Ok(Ok((socket, _))) => {
                    if run_peer_session(&runtime, &node_id, &endpoint, is_candidate, socket).await {
                        if endpoint.source == PeerEndpointSource::Mdns {
                            last_connected_mdns = Some(endpoint.clone());
                        }
                        last_connected = Some(endpoint.url);
                        connected = true;
                        break;
                    }
                }
                Ok(Err(error)) if failures < 3 => eprintln!("连接 {} 失败：{error}", endpoint.url),
                Err(_) if failures < 3 => eprintln!("连接 {} 超时", endpoint.url),
                _ => {}
            }
        }
        failures = if connected {
            0
        } else {
            failures.saturating_add(1)
        };
        let backoff = (1u64 << failures.min(5)) * 1_000;
        let jitter = (Uuid::new_v4().as_u128() % 400) as u64;
        tokio::select! {
            _ = candidates.changed() => {}
            _ = tokio::time::sleep(Duration::from_millis(backoff + jitter)) => {}
        }
    }
}

async fn run_peer_session(
    runtime: &Arc<NodeRuntime>,
    node_id: &str,
    endpoint: &PeerEndpoint,
    is_candidate: impl FnOnce() -> bool,
    socket: PeerSocket,
) -> bool {
    let MaybeTlsStream::Plain(tcp) = socket.get_ref() else {
        return false;
    };
    if !tcp
        .peer_addr()
        .is_ok_and(|peer| is_allowed_peer_address(peer.ip()))
    {
        return false;
    }
    let (writer, mut reader) = socket.split();
    let Ok(Some(Ok(Message::Text(body)))) =
        tokio::time::timeout(Duration::from_secs(10), reader.next()).await
    else {
        return false;
    };
    let Ok(WireMessage::Hello { node }) = serde_json::from_str(&body) else {
        return false;
    };
    // An mDNS dial can finish validation when a newer advertisement replaces its address.
    if node.node_id != node_id
        || runtime.stopping.load(Ordering::SeqCst)
        || (endpoint.source != PeerEndpointSource::Mdns && !is_candidate())
    {
        return false;
    }
    #[cfg(not(target_os = "android"))]
    if endpoint.source == PeerEndpointSource::Tailscale && !tailscale::is_desktop_node(&node) {
        return false;
    }
    let Some(peer) = server::peer_from_hello(node, runtime, Some(endpoint.url.clone())) else {
        return false;
    };
    let reader = reader.filter_map(|frame| {
        std::future::ready(match frame {
            Ok(Message::Text(body)) => Some(Ok(server::PeerFrame::Text(body))),
            Ok(Message::Binary(bytes)) => Some(Ok(server::PeerFrame::ClipboardChunk(bytes))),
            Ok(Message::Close(_)) | Err(_) => Some(Err(())),
            _ => None,
        })
    });
    server::run_native_peer(
        runtime,
        peer,
        writer,
        reader,
        Message::Text,
        Message::Binary,
        true,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{dial_peer, service_info, TXT_PROPERTY_MAX_BYTES};
    use crate::model::WireMessage;
    use crate::runtime::{NodeProfile, NodeRuntime, PeerEndpointSource};
    use crate::server;
    use futures_util::{SinkExt, StreamExt};
    use std::collections::HashSet;
    use std::net::IpAddr;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::time::timeout;
    use tokio_tungstenite::{accept_async, tungstenite::Message};
    use uuid::Uuid;

    #[cfg(not(target_os = "android"))]
    #[tokio::test]
    async fn native_peer_keeps_reading_while_network_delays_outbound_frames() {
        use std::sync::Arc;
        use tokio::sync::{mpsc, Notify};

        let data = tempfile::tempdir().unwrap();
        let local = NodeRuntime::new_with_profile(
            data.path().join("local"),
            37880,
            "test".into(),
            NodeProfile::Headless,
        )
        .unwrap();
        let remote = NodeRuntime::new_with_profile(
            data.path().join("remote"),
            37881,
            "test".into(),
            NodeProfile::Headless,
        )
        .unwrap();
        let mut node = remote.node_info();
        let peer = server::peer_from_hello(node.clone(), &local, None).unwrap();
        let (inbound, receiver) = mpsc::channel(4);
        let reader = Box::pin(futures_util::stream::unfold(
            receiver,
            |mut receiver| async {
                receiver.recv().await.map(|message| {
                    (
                        Ok(server::PeerFrame::Text(
                            serde_json::to_string(&message).unwrap(),
                        )),
                        receiver,
                    )
                })
            },
        ));
        let writing = Arc::new(Notify::new());
        let writer = Box::pin(futures_util::sink::unfold(
            writing.clone(),
            |started, _: String| async move {
                started.notify_one();
                std::future::pending::<Result<Arc<Notify>, ()>>().await
            },
        ));
        let runtime = local.clone();
        let connection = tokio::spawn(async move {
            server::run_native_peer(
                &runtime,
                peer,
                writer,
                reader,
                |body| body,
                |_| unreachable!(),
                false,
            )
            .await
        });
        timeout(Duration::from_secs(2), writing.notified())
            .await
            .unwrap();
        for index in 0..8 {
            let name = format!("Node update {index}");
            node.node_name = name.clone();
            inbound
                .send(WireMessage::Hello { node: node.clone() })
                .await
                .unwrap();
            timeout(Duration::from_secs(1), async {
                while local.peer_name(&node.node_id).as_deref() != Some(&name) {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await
            .expect("inbound frames must not wait for the outbound buffers");
        }
        drop(inbound);
        assert!(timeout(Duration::from_secs(2), connection)
            .await
            .unwrap()
            .unwrap());
        assert!(!local.has_peer_channel(&node.node_id));
    }

    #[cfg(not(target_os = "android"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "发送两次同时接近文本和图片上限的剪贴板内容并检查单帧节点的连接"]
    async fn large_mixed_clipboard_reaches_both_websocket_endpoints() {
        use base64::{engine::general_purpose::STANDARD, Engine};

        let data = tempfile::tempdir().unwrap();
        let server_root = data.path().join("server");
        let client_root = data.path().join("client");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_node = NodeRuntime::new_with_profile(
            server_root,
            address.port(),
            "test".into(),
            NodeProfile::Headless,
        )
        .unwrap();
        let client_node =
            NodeRuntime::new_with_profile(client_root, 0, "test".into(), NodeProfile::Headless)
                .unwrap();
        let app = server::router(server_node.clone(), data.path().join("web"));
        let server_task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let peer_id = server_node.node_id();
        let endpoints = client_node
            .offer_peer_endpoints(
                &peer_id,
                PeerEndpointSource::Mdns,
                vec![format!("ws://{address}/api/v1/ws")],
            )
            .unwrap();
        let dialer = tokio::spawn(dial_peer(client_node.clone(), peer_id.clone(), endpoints));
        let (mut single_frame_peer, _) =
            tokio_tungstenite::connect_async(format!("ws://{address}/api/v1/ws"))
                .await
                .unwrap();
        let mut single_frame_node = client_node.node_info();
        single_frame_node.node_id = Uuid::new_v4().to_string();
        single_frame_node
            .capabilities
            .retain(|capability| capability != crate::model::CLIPBOARD_STREAM_CAPABILITY);
        single_frame_peer
            .send(Message::Text(
                serde_json::to_string(&WireMessage::Hello {
                    node: single_frame_node.clone(),
                })
                .unwrap(),
            ))
            .await
            .unwrap();
        timeout(Duration::from_secs(5), async {
            while !server_node.has_peer_channel(&single_frame_node.node_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let mut image = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut image, 2048, 2048);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_compression(png::Compression::NoCompression);
            let pixels: Vec<u8> = (0..2048 * 2048 * 3)
                .map(|index| (index % 251) as u8)
                .collect();
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
        let line = "MeshShare workspace sync: file ready.\n";
        let text = line.repeat(crate::model::CLIPBOARD_TEXT_LIMIT / line.len());
        let wait_for_event = |receiver: std::sync::Arc<NodeRuntime>, event_id: String| async move {
            timeout(Duration::from_secs(25), async {
                loop {
                    if receiver
                        .clipboard_snapshot()
                        .is_some_and(|snapshot| snapshot.event_id == event_id)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            receiver.clipboard_snapshot().unwrap()
        };

        // 先由接收拨号连接的节点发送，再沿同一连接反向发送。
        let published = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(25))
            .build()
            .unwrap()
            .post(format!("http://{address}/api/v1/clipboard"))
            .json(&serde_json::json!({
                "text": &text,
                "image_png": STANDARD.encode(&image),
                "source_name": "server",
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<crate::model::ClipboardSnapshot>()
            .await
            .unwrap();
        assert!(
            serde_json::to_string(&WireMessage::ClipboardSnapshot {
                snapshot: published.clone()
            })
            .unwrap()
            .len()
                > 32 * 1024 * 1024
        );
        let received = wait_for_event(client_node.clone(), published.event_id.clone()).await;
        assert!(received.text.as_deref() == published.text.as_deref());
        assert!(received.image_png.as_deref() == published.image_png.as_deref());
        let returned = client_node
            .create_local_clipboard_named(Some(text), Some(image), "client".into())
            .unwrap();
        let received = wait_for_event(server_node, returned.event_id.clone()).await;
        assert!(received.text.as_deref() == returned.text.as_deref());
        assert!(received.image_png.as_deref() == returned.image_png.as_deref());
        single_frame_peer
            .send(Message::Text(
                serde_json::to_string(&WireMessage::Ping { at_ms: 123 }).unwrap(),
            ))
            .await
            .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                let Message::Text(body) = single_frame_peer.next().await.unwrap().unwrap() else {
                    panic!("单帧节点应继续收到控制消息");
                };
                match serde_json::from_str::<WireMessage>(&body).unwrap() {
                    WireMessage::Pong { at_ms: 123 } => break,
                    WireMessage::Hello { .. } | WireMessage::Ping { .. } => {}
                    _ => panic!("单帧节点不应收到超限剪贴板"),
                }
            }
        })
        .await
        .unwrap();
        dialer.abort();
        server_task.abort();
        let _ = dialer.await;
        let _ = server_task.await;
    }

    #[test]
    fn mdns_service_advertises_each_address_on_the_selected_port() {
        let data = std::env::temp_dir().join(format!("meshshare-mdns-service-{}", Uuid::new_v4()));
        let runtime =
            NodeRuntime::new_with_profile(data.clone(), 37881, "test".into(), NodeProfile::Android)
                .expect("create runtime");
        let addresses = [
            IpAddr::from([192, 168, 1, 2]),
            IpAddr::from([192, 168, 2, 2]),
        ];
        let node = runtime.node_info();
        let info = service_info(&node, &addresses).expect("compose mDNS service");
        assert_eq!(info.get_port(), 37881);
        assert_eq!(
            info.get_property_val_str("node_id"),
            Some(node.node_id.as_str())
        );
        assert_eq!(info.get_addresses(), &HashSet::from(addresses));
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn mdns_txt_properties_fit_with_desktop_capabilities_and_long_names() {
        let data = std::env::temp_dir().join(format!("meshshare-mdns-txt-{}", Uuid::new_v4()));
        let runtime = NodeRuntime::new_with_profile(
            data.clone(),
            37881,
            "test".into(),
            NodeProfile::Desktop,
        )
        .expect("create runtime");
        let mut node = runtime.node_info();
        node.capabilities.push("x".repeat(300));
        node.node_name = "测".repeat(86);
        let addresses = [IpAddr::from([192, 168, 1, 2])];
        let info = service_info(&node, &addresses).expect("compose mDNS service");
        for property in info.get_properties().iter() {
            let encoded_len =
                property.key().len() + property.val().map_or(0, |value| value.len() + 1);
            assert!(
                encoded_len <= TXT_PROPERTY_MAX_BYTES,
                "TXT 属性 {} 超过单条长度上限：{encoded_len}",
                property.key()
            );
        }
        let expected_name = "测".repeat(81);
        assert_eq!(
            info.get_property_val_str("node_name"),
            Some(expected_name.as_str())
        );
        assert_eq!(
            info.get_property_val_str("node_id"),
            Some(node.node_id.as_str())
        );
        let protocol = crate::model::PROTOCOL_VERSION.to_string();
        assert_eq!(
            info.get_property_val_str("protocol"),
            Some(protocol.as_str())
        );
        let _ = std::fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn mdns_rediscovery_preserves_a_handshake_in_progress() {
        let data = std::env::temp_dir().join(format!("meshshare-mdns-hello-{}", Uuid::new_v4()));
        let runtime =
            NodeRuntime::new_with_profile(data.clone(), 0, "test".into(), NodeProfile::Android)
                .expect("create runtime");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind peer");
        let address = listener.local_addr().expect("peer address");
        let unavailable = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stale route");
        let stale_address = unavailable.local_addr().expect("stale address");
        let working_url = format!("ws://{address}/api/v1/ws");
        let mut peer = runtime.node_info();
        peer.node_id = Uuid::new_v4().to_string();
        peer.port = address.port();
        let peer_id = peer.node_id.clone();
        let candidates = runtime
            .offer_peer_endpoints(
                &peer_id,
                PeerEndpointSource::Mdns,
                vec![working_url.clone()],
            )
            .expect("start dialer");
        let dialer = tokio::spawn(dial_peer(runtime.clone(), peer_id.clone(), candidates));
        let mut socket = timeout(Duration::from_secs(5), async {
            let (stream, _) = listener.accept().await.expect("accept TCP connection");
            accept_async(stream).await.expect("upgrade WebSocket")
        })
        .await
        .expect("connect to initial address");

        assert!(runtime
            .offer_peer_endpoints(
                &peer_id,
                PeerEndpointSource::Mdns,
                vec![format!("ws://{stale_address}/api/v1/ws")],
            )
            .is_none());
        let hello =
            serde_json::to_string(&WireMessage::Hello { node: peer }).expect("encode hello");
        socket.send(Message::Text(hello)).await.expect("send hello");
        let reply = timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("dialer responds to hello");
        let Some(Ok(Message::Text(body))) = reply else {
            panic!("expected hello response, got {reply:?}");
        };
        let WireMessage::Hello { node } = serde_json::from_str(&body).expect("decode hello") else {
            panic!("expected a hello message");
        };
        assert_eq!(node.node_id, runtime.node_id());
        assert_eq!(
            runtime.peer(&peer_id).and_then(|peer| peer.endpoint),
            Some(working_url)
        );

        runtime.stopping.store(true, Ordering::SeqCst);
        dialer.abort();
        let _ = dialer.await;
        let _ = std::fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn peer_reconnects_to_last_working_mdns_address() {
        let server_data =
            std::env::temp_dir().join(format!("meshshare-reconnect-server-{}", Uuid::new_v4()));
        let client_data =
            std::env::temp_dir().join(format!("meshshare-reconnect-client-{}", Uuid::new_v4()));
        let static_root = server_data.join("web");
        std::fs::create_dir_all(&static_root).expect("create static directory");
        std::fs::write(static_root.join("index.html"), "<html></html>")
            .expect("write static index");
        // 重连断言只需要远端的快照存储。使用只读配置，
        // 该网络测试就无法通过正常对端路径
        // 把测试文本写进宿主系统剪贴板。
        let server_runtime = NodeRuntime::new_with_profile(
            server_data.clone(),
            0,
            env!("CARGO_PKG_VERSION").into(),
            NodeProfile::Android,
        )
        .expect("create server runtime");
        let client_runtime =
            NodeRuntime::new(client_data.clone(), 0, env!("CARGO_PKG_VERSION").into())
                .expect("create client runtime");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind server listener");
        let address = listener.local_addr().expect("server address");
        let server_app = server::router(server_runtime.clone(), static_root.clone());
        let mut server_task = tokio::spawn(async move {
            axum::serve(
                listener,
                server_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .expect("serve server router");
        });
        let peer_id = server_runtime.node_id();
        let working_url = format!("ws://{address}/api/v1/ws");
        let unavailable = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind unreachable WebSocket route");
        let rejected_url = format!(
            "ws://{}/api/v1/ws",
            unavailable.local_addr().expect("unreachable route address")
        );
        let rejecting_task = tokio::spawn(async move {
            while let Ok((socket, _)) = unavailable.accept().await {
                drop(socket);
            }
        });
        let candidates = client_runtime
            .offer_peer_endpoints(
                &peer_id,
                PeerEndpointSource::Mdns,
                vec![rejected_url.clone(), working_url.clone()],
            )
            .expect("start dialer");
        let client_task = tokio::spawn(dial_peer(
            client_runtime.clone(),
            peer_id.clone(),
            candidates,
        ));

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if client_runtime
                    .peers
                    .read()
                    .get(&peer_id)
                    .is_some_and(|peer| peer.online)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("peer should connect");

        assert!(client_runtime
            .offer_peer_endpoints(&peer_id, PeerEndpointSource::Mdns, vec![rejected_url],)
            .is_none());

        assert_eq!(
            client_runtime.peer(&peer_id).and_then(|peer| peer.endpoint),
            Some(working_url.clone()),
        );

        client_runtime
            .create_local_clipboard_named(
                Some("reconnect-state".to_string()),
                None,
                "client".to_string(),
            )
            .expect("create reconnect clipboard state");

        server_runtime.stopping.store(true, Ordering::SeqCst);
        server_task.abort();
        let _ = (&mut server_task).await;

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if client_runtime
                    .peers
                    .read()
                    .get(&peer_id)
                    .is_none_or(|peer| !peer.online)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("peer should be marked offline");

        server_runtime.stopping.store(false, Ordering::SeqCst);
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .expect("rebind server listener");
        let server_app = server::router(server_runtime.clone(), static_root);
        server_task = tokio::spawn(async move {
            axum::serve(
                listener,
                server_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .expect("serve restarted router");
        });

        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if client_runtime
                    .peers
                    .read()
                    .get(&peer_id)
                    .is_some_and(|peer| peer.online)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("peer should reconnect to the last working mDNS address");

        assert_eq!(
            client_runtime.peer(&peer_id).and_then(|peer| peer.endpoint),
            Some(working_url),
        );

        assert_eq!(client_runtime.peers_snapshot().len(), 1);

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if server_runtime
                    .clipboard_snapshot()
                    .is_some_and(|snapshot| snapshot.text.as_deref() == Some("reconnect-state"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("reconnect should exchange the latest clipboard snapshot");

        client_runtime.stopping.store(true, Ordering::SeqCst);
        server_runtime.stopping.store(true, Ordering::SeqCst);
        client_task.abort();
        server_task.abort();
        rejecting_task.abort();
        let _ = client_task.await;
        let _ = server_task.await;
        let _ = rejecting_task.await;
        let _ = std::fs::remove_dir_all(server_data);
        let _ = std::fs::remove_dir_all(client_data);
    }
}
