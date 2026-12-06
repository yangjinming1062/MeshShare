use super::{validate_offer, AppState, MAX_WIRE_ERROR_LENGTH};
use crate::model::{
    AddressInfo, ClipboardSnapshot, HardwareMetrics, NodeInfo, PeerInfo, TransferAction,
    TransferStatus, WireMessage, METRICS_NETWORK_CAPABILITY, METRICS_SYSTEM_CAPABILITY,
};
use crate::runtime::{is_allowed_peer_address, valid_history_deletions, NodeRuntime};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        ConnectInfo, State, WebSocketUpgrade,
    },
    http::{header, HeaderMap},
    response::IntoResponse,
};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use std::{net::SocketAddr, sync::Arc, time::Duration};

pub(super) const PEER_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_METRIC_GPU_COUNT: usize = 64;
const MAX_METRIC_GPU_NAME_LENGTH: usize = 256;
const MAX_METRIC_REASON_LENGTH: usize = 512;
const MAX_METRIC_CPU_MODEL_LENGTH: usize = 256;
const MAX_METRIC_DISK_COUNT: usize = 128;
const MAX_METRIC_DISK_NAME_LENGTH: usize = 256;
const MAX_METRIC_DISK_PATH_LENGTH: usize = 1_024;
const MAX_METRIC_FILESYSTEM_LENGTH: usize = 128;

async fn send_wire<Frame, Writer>(
    writer: &mut Writer,
    text: fn(String) -> Frame,
    message: WireMessage,
) -> bool
where
    Writer: Sink<Frame> + Unpin,
{
    let Ok(body) = serde_json::to_string(&message) else {
        return false;
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(10), writer.send(text(body))).await,
        Ok(Ok(()))
    )
}

pub(super) async fn websocket(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> impl IntoResponse {
    ws.max_message_size(32 * 1024 * 1024)
        .max_frame_size(32 * 1024 * 1024)
        .on_upgrade(move |socket| {
            handle_socket(
                socket,
                state.runtime,
                connect_info.map(|info| info.0),
                !headers.contains_key(header::ORIGIN),
            )
        })
}

async fn handle_socket(
    socket: WebSocket,
    runtime: Arc<NodeRuntime>,
    remote_address: Option<SocketAddr>,
    native_peer: bool,
) {
    let (mut sender, reader) = socket.split();
    let mut receiver = reader.filter_map(|frame| {
        std::future::ready(match frame {
            Ok(Message::Text(body)) => Some(serde_json::from_str(&body).map_err(|_| ())),
            Ok(Message::Close(_)) | Err(_) => Some(Err(())),
            _ => None,
        })
    });
    let hello = WireMessage::Hello {
        node: runtime.node_info(),
    };
    if !send_wire(&mut sender, Message::Text, hello).await {
        return;
    }
    match tokio::time::timeout(PEER_HANDSHAKE_TIMEOUT, receiver.next()).await {
        Ok(Some(Ok(WireMessage::Hello { node }))) if native_peer => {
            if let Some(peer) = incoming_peer_from_hello(node, &runtime, remote_address) {
                run_native_peer(&runtime, peer, sender, receiver, Message::Text, false).await;
            }
        }
        Ok(Some(Ok(WireMessage::Ping { at_ms }))) => {
            let mut events = runtime.subscribe();
            let mut clipboard = runtime.subscribe_clipboard();
            if !send_wire(&mut sender, Message::Text, WireMessage::Pong { at_ms }).await {
                return;
            }
            let mut status = tokio::time::interval(Duration::from_secs(1));
            loop {
                let message = tokio::select! {
                    _ = status.tick() => {
                        if runtime.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                            break;
                        }
                        continue;
                    }
                    inbound = receiver.next() => match inbound {
                        Some(Ok(WireMessage::Ping { at_ms })) => WireMessage::Pong { at_ms },
                        Some(Ok(WireMessage::Hello { .. }) | Err(())) | None => break,
                        _ => continue,
                    },
                    event = events.recv() => match event {
                        Ok(event) => event,
                        Err(_) => break,
                    },
                    _ = clipboard.changed() => {
                        let event_id = clipboard.borrow_and_update().clone();
                        let Some(event_id) = event_id else { continue };
                        WireMessage::ClipboardChanged { event_id }
                    }
                };
                if !send_wire(&mut sender, Message::Text, message).await {
                    break;
                }
            }
        }
        _ => {}
    }
}

pub(crate) async fn run_native_peer<Frame, Writer, Reader>(
    runtime: &Arc<NodeRuntime>,
    peer: PeerInfo,
    mut writer: Writer,
    mut reader: Reader,
    text: fn(String) -> Frame,
    send_hello: bool,
) -> bool
where
    Writer: Sink<Frame> + Unpin,
    Reader: Stream<Item = Result<WireMessage, ()>> + Unpin,
{
    let (outgoing, mut replies) = crate::runtime::peer_channel(64);
    let Some(session) = runtime.attach_peer_session(peer, outgoing) else {
        return false;
    };
    if send_hello
        && !send_wire(
            &mut writer,
            text,
            WireMessage::Hello {
                node: runtime.node_info(),
            },
        )
        .await
    {
        return false;
    }
    let peer_id = session.node_id();
    let initial_sync = sync_peer_state(runtime, peer_id);
    tokio::pin!(initial_sync);
    let mut syncing = true;
    let mut maintenance = tokio::time::interval(Duration::from_secs(1));
    maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_pong = tokio::time::Instant::now();
    while !runtime.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        let message = tokio::select! {
            _ = &mut initial_sync, if syncing => {
                syncing = false;
                continue;
            }
            _ = maintenance.tick() => {
                runtime.flush_clipboard_resync(peer_id);
                runtime.flush_history_deletions(peer_id);
                continue;
            }
            _ = heartbeat.tick() => {
                if last_pong.elapsed() > Duration::from_secs(30) {
                    break;
                }
                WireMessage::Ping { at_ms: crate::clock::now_millis() }
            }
            message = replies.recv() => {
                let Some(message) = message else { break };
                message
            }
            inbound = reader.next() => {
                let Some(Ok(message)) = inbound else { break };
                if matches!(&message, WireMessage::Pong { .. }) {
                    last_pong = tokio::time::Instant::now();
                }
                let hello = matches!(&message, WireMessage::Hello { .. });
                if handle_wire_message(message, runtime, Some(peer_id)).await.is_none() && hello {
                    break;
                }
                continue;
            }
        };
        if !send_wire(&mut writer, text, message).await {
            break;
        }
    }
    true
}

pub(super) fn incoming_peer_from_hello(
    node: NodeInfo,
    runtime: &NodeRuntime,
    remote_address: Option<SocketAddr>,
) -> Option<PeerInfo> {
    let address = remote_address.filter(|address| is_allowed_peer_address(address.ip()))?;
    let endpoint = format!("ws://{}:{}/api/v1/ws", address.ip(), node.port);
    peer_from_hello(node, runtime, Some(endpoint))
}

pub(crate) fn peer_from_hello(
    node: NodeInfo,
    runtime: &NodeRuntime,
    endpoint: Option<String>,
) -> Option<PeerInfo> {
    if !validate_node_info(&node)
        || node.node_id == runtime.node_id()
        || node.protocol_version != crate::model::PROTOCOL_VERSION
    {
        return None;
    }
    let mobile_addresses = node.mobile_addresses;
    let addresses = node
        .addresses
        .into_iter()
        .filter_map(|mut address| {
            is_allowed_advertised_address(&address).then(|| {
                address.url = format!("http://{}:{}", address.address, node.port);
                address
            })
        })
        .collect::<Vec<_>>();
    let endpoint = endpoint.or_else(|| {
        addresses
            .first()
            .map(|address| format!("ws://{}:{}/api/v1/ws", address.address, node.port))
    });
    Some(PeerInfo {
        node_id: node.node_id,
        node_name: node.node_name,
        platform: node.platform,
        addresses,
        mobile_addresses,
        capabilities: node.capabilities,
        terminal: node.terminal,
        online: true,
        last_seen_ms: crate::clock::now_millis(),
        endpoint,
        source: "websocket".to_string(),
        metrics: None,
        metrics_received_at_ms: None,
        metrics_stale: false,
    })
}

pub(crate) async fn sync_peer_state(runtime: &Arc<NodeRuntime>, node_id: &str) {
    if let Some(snapshot) = runtime.clipboard_snapshot() {
        let _ = runtime
            .send_to_peer_with_retry(node_id, WireMessage::ClipboardSnapshot { snapshot })
            .await;
    }
    replay_active_offers(runtime, node_id).await;
    for progress in runtime.receiver_reconciliation(node_id) {
        let _ = runtime
            .send_to_peer_with_retry(node_id, WireMessage::TransferProgress { progress })
            .await;
    }
    let _ = runtime.flush_history_deletions(node_id);
}

pub(crate) async fn handle_wire_message(
    message: WireMessage,
    runtime: &Arc<NodeRuntime>,
    current_peer: Option<&str>,
) -> Option<String> {
    if let Some(peer_id) = current_peer {
        runtime.touch_peer(peer_id);
    }
    match message {
        WireMessage::Hello { node } => {
            if current_peer.map_or_else(
                || runtime.has_peer_channel(&node.node_id),
                |peer_id| peer_id != node.node_id,
            ) {
                return None;
            }
            let peer = peer_from_hello(node, runtime, None)?;
            let node_id = peer.node_id.clone();
            runtime.set_peer(peer);
            Some(node_id)
        }
        WireMessage::Ping { at_ms } => {
            if let Some(peer_id) = current_peer {
                let _ = runtime.send_to_peer(peer_id, WireMessage::Pong { at_ms });
            }
            current_peer.map(str::to_string)
        }
        WireMessage::Pong { .. }
        | WireMessage::ClipboardChanged { .. }
        | WireMessage::TransferHistoryDeleted { .. } => current_peer.map(str::to_string),
        WireMessage::ClipboardUpdate { event } => {
            let peer_id = current_peer?;
            receive_clipboard(runtime, peer_id, event.into_snapshot(String::new())).await;
            Some(peer_id.to_string())
        }
        WireMessage::ClipboardSnapshot { snapshot } => {
            let peer_id = current_peer?;
            receive_clipboard(runtime, peer_id, snapshot).await;
            Some(peer_id.to_string())
        }
        WireMessage::TransferOffer { offer } => {
            let peer_id = current_peer?;
            if offer.source_node_id != peer_id
                || offer.target_node_id != runtime.node_id()
                || validate_offer(&offer, true).is_err()
            {
                return Some(peer_id.to_string());
            }
            if let Ok((progress, _)) = runtime.receive_offer(offer) {
                let _ = runtime
                    .send_to_peer_with_retry(
                        peer_id,
                        WireMessage::TransferProgress {
                            progress: progress.without_offer(),
                        },
                    )
                    .await;
            }
            Some(peer_id.to_string())
        }
        WireMessage::TransferAction {
            transfer_id,
            action,
            reason,
            retry_count,
        } => {
            if reason
                .as_ref()
                .is_some_and(|value| value.len() > MAX_WIRE_ERROR_LENGTH)
            {
                return current_peer.map(str::to_string);
            }
            apply_transfer_action(
                runtime,
                current_peer?,
                &transfer_id,
                action,
                reason,
                retry_count,
            );
            current_peer.map(str::to_string)
        }
        WireMessage::TransferProgress { progress } => {
            let peer = current_peer?;
            runtime.apply_peer_progress(peer, progress, None);
            Some(peer.to_string())
        }
        WireMessage::TransferHistoryDelete { entries } => {
            let peer_id = current_peer?;
            if valid_history_deletions(&entries) {
                match runtime.forget_transfer_history_from_peer(peer_id, &entries) {
                    Ok((removed, confirmed)) => {
                        if removed > 0 {
                            runtime.publish_event(WireMessage::TransferHistoryDeleted {
                                transfer_ids: confirmed
                                    .iter()
                                    .map(|entry| entry.transfer_id.clone())
                                    .collect(),
                            });
                        }
                        if !confirmed.is_empty() {
                            runtime.send_to_peer(
                                peer_id,
                                WireMessage::TransferHistoryDeleteAck { entries: confirmed },
                            );
                        }
                    }
                    Err(error) => eprintln!("保存对端传输历史删除失败：{error}"),
                }
            }
            Some(peer_id.to_string())
        }
        WireMessage::TransferHistoryDeleteAck { entries } => {
            let peer_id = current_peer?;
            if valid_history_deletions(&entries) {
                if let Err(error) = runtime.confirm_history_deletions(peer_id, &entries) {
                    eprintln!("确认传输历史删除失败：{error}");
                }
            }
            Some(peer_id.to_string())
        }
        WireMessage::MetricsUpdate { metrics } => {
            let peer_id = current_peer?;
            if validate_metrics(&metrics)
                && (runtime.peer_supports(peer_id, METRICS_SYSTEM_CAPABILITY)
                    || runtime.peer_supports(peer_id, METRICS_NETWORK_CAPABILITY))
                && runtime.update_peer_metrics(peer_id, metrics.clone())
            {
                runtime.publish_event(WireMessage::MetricsUpdate { metrics });
            }
            Some(peer_id.to_string())
        }
    }
}

async fn receive_clipboard(runtime: &Arc<NodeRuntime>, peer_id: &str, snapshot: ClipboardSnapshot) {
    let runtime = runtime.clone();
    let peer_id = peer_id.to_owned();
    if let Err(error) =
        tokio::task::spawn_blocking(move || runtime.receive_clipboard(&peer_id, snapshot)).await
    {
        eprintln!("处理对端剪贴板失败：{error}");
    }
}

async fn replay_active_offers(runtime: &Arc<NodeRuntime>, peer_id: &str) {
    for progress in runtime.transfers_snapshot() {
        let Some(offer) = progress.offer else {
            continue;
        };
        if offer.source_node_id != runtime.node_id()
            || offer.target_node_id != peer_id
            || !matches!(
                progress.status,
                TransferStatus::Waiting | TransferStatus::Accepted | TransferStatus::Uploading
            )
        {
            continue;
        }
        let _ = runtime
            .send_to_peer_with_retry(peer_id, WireMessage::TransferOffer { offer })
            .await;
    }
}

pub(super) fn validate_metrics(metrics: &HardwareMetrics) -> bool {
    !metrics.node_id.trim().is_empty()
        && metrics.node_id.len() <= 256
        && metrics.cpu_model.as_ref().is_none_or(|value| {
            !value.trim().is_empty() && value.len() <= MAX_METRIC_CPU_MODEL_LENGTH
        })
        && metrics
            .cpu_logical_cores
            .is_none_or(|value| (1..=4096).contains(&value))
        && metrics
            .cpu_physical_cores
            .is_none_or(|value| (1..=4096).contains(&value))
        && metrics
            .cpu_frequency_mhz
            .is_none_or(|value| (1..=100_000).contains(&value))
        && metrics.memory_available_bytes.is_none_or(|value| {
            metrics
                .memory_total_bytes
                .is_none_or(|total| value <= total)
        })
        && metrics
            .swap_used_bytes
            .is_none_or(|value| metrics.swap_total_bytes.is_none_or(|total| value <= total))
        && metrics.load_average.as_ref().is_none_or(|value| {
            [value.one, value.five, value.fifteen]
                .iter()
                .all(|item| item.is_finite() && *item >= 0.0)
        })
        && metrics.gpus.len() <= MAX_METRIC_GPU_COUNT
        && metrics.gpus.iter().all(|gpu| {
            !gpu.name.trim().is_empty()
                && gpu.name.len() <= MAX_METRIC_GPU_NAME_LENGTH
                && gpu
                    .unavailable_reason
                    .as_ref()
                    .is_none_or(|value| value.len() <= MAX_METRIC_REASON_LENGTH)
                && gpu
                    .utilization_percent
                    .is_none_or(|value| value.is_finite() && (0.0..=100.0).contains(&value))
        })
        && metrics.disks.len() <= MAX_METRIC_DISK_COUNT
        && metrics.disks.iter().all(|disk| {
            !disk.name.trim().is_empty()
                && disk.name.len() <= MAX_METRIC_DISK_NAME_LENGTH
                && disk.mount_point.len() <= MAX_METRIC_DISK_PATH_LENGTH
                && disk.file_system.len() <= MAX_METRIC_FILESYSTEM_LENGTH
                && disk.available_bytes <= disk.total_bytes
        })
}

fn valid_terminal_keys(node: &NodeInfo) -> bool {
    let offers_terminal = node
        .capabilities
        .iter()
        .any(|cap| cap == crate::model::TERMINAL_SSH_CAPABILITY);
    let keys = &node.terminal;
    let valid_pin = |pin: &str| {
        pin.len() == 50
            && pin
                .parse::<russh::keys::ssh_key::Fingerprint>()
                .is_ok_and(|fp| fp.algorithm() == russh::keys::HashAlg::Sha256)
    };
    !node.node_id.chars().any(char::is_control)
        && valid_pin(&keys.client_fingerprint)
        && offers_terminal == keys.host_fingerprint.is_some()
        && keys
            .host_fingerprint
            .as_deref()
            .is_none_or(|pin| node.platform != "android" && valid_pin(pin))
}

pub(crate) fn validate_node_info(node: &NodeInfo) -> bool {
    !node.node_id.trim().is_empty()
        && node.node_id.len() <= 256
        && node.node_name.len() <= 256
        && node.version.len() <= 64
        && node.platform.len() <= 64
        && node.addresses.len() <= 32
        && node.mobile_addresses.len() <= 32
        && node.capabilities.len() <= 64
        && valid_terminal_keys(node)
        && node.addresses.iter().all(|address| {
            address.address.len() <= 64
                && address.url.len() <= 512
                && address.label.len() <= 256
                && address.kind.len() <= 64
        })
        && node.mobile_addresses.iter().all(|address| {
            address.address.len() <= 64
                && address.url.len() <= 512
                && address.label.len() <= 256
                && address.kind.len() <= 64
                && is_allowed_advertised_address(address)
                && address
                    .url
                    .starts_with(&format!("https://{}:", address.address))
        })
        && node
            .capabilities
            .iter()
            .all(|capability| !capability.is_empty() && capability.len() <= 128)
}

fn is_allowed_advertised_address(address: &AddressInfo) -> bool {
    address.address.parse().is_ok_and(is_allowed_peer_address)
}

fn apply_transfer_action(
    runtime: &NodeRuntime,
    peer_id: &str,
    transfer_id: &str,
    action: TransferAction,
    reason: Option<String>,
    retry_count: u32,
) {
    let Some((source, target)) = runtime.transfer_peer_ids(transfer_id) else {
        return;
    };
    if peer_id != source && peer_id != target {
        return;
    }
    let progress = match action {
        TransferAction::Accept if peer_id == target => {
            runtime.mark_transfer_accepted(transfer_id, retry_count)
        }
        TransferAction::Accept => return,
        terminal => {
            let message = reason.unwrap_or_else(|| {
                match terminal {
                    TransferAction::Reject => "接收端拒绝了传输",
                    TransferAction::Cancel => "传输已取消",
                    _ => "文件上传失败，已停止重试",
                }
                .into()
            });
            runtime.fail_transfer_at_generation(
                transfer_id,
                message,
                terminal.status(),
                Some(retry_count),
            )
        }
    };
    if let Some(progress) = progress {
        runtime.publish_event(WireMessage::TransferProgress { progress });
    }
}
