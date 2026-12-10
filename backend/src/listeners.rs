use crate::{control::ControlPlane, mobile_tls::MobileCa, runtime, server};
use anyhow::Context;
use axum::Router;
use axum_server::tls_rustls::RustlsConfig;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const RESCAN_INTERVAL: Duration = Duration::from_secs(2);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct HttpPortsUnavailable(RangeInclusive<u16>);

impl fmt::Display for HttpPortsUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "无法监听本机 HTTP，端口 {}–{} 均不可用",
            self.0.start(),
            self.0.end()
        )
    }
}

struct Listener {
    handle: axum_server::Handle<SocketAddr>,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.handle.graceful_shutdown(Some(SHUTDOWN_TIMEOUT));
    }
}

struct Listeners {
    http: BTreeMap<Ipv4Addr, Listener>,
    https: BTreeMap<Ipv4Addr, Listener>,
    failed_binds: BTreeSet<(Ipv4Addr, u16)>,
    last_candidates: BTreeSet<Ipv4Addr>,
    last_network_rebind_generation: u64,
    http_port: u16,
    https_port: u16,
    tls: RustlsConfig,
    certificate_addresses: BTreeSet<Ipv4Addr>,
    ca: MobileCa,
    app: Router,
}

pub async fn start(
    data_dir: PathBuf,
    static_root: PathBuf,
    version: String,
    profile: runtime::NodeProfile,
    make_control: impl FnOnce(Arc<runtime::NodeRuntime>) -> Arc<ControlPlane>,
) -> anyhow::Result<(Arc<runtime::NodeRuntime>, JoinHandle<()>)> {
    let interfaces = runtime::ListenerInterfaces::read(profile);
    let (mut listeners, runtime) = Listeners::start(
        data_dir,
        static_root,
        version,
        crate::NODE_PORTS,
        &interfaces.candidates,
        profile,
        make_control,
    )
    .await?;
    listeners.reconcile(&runtime, &interfaces).await;
    runtime.spawn_outgoing_upload_supervisor();
    let owner = runtime.clone();
    let listener_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(RESCAN_INTERVAL).await;
            if owner.stopping.load(Ordering::SeqCst) {
                break;
            }
            listeners
                .reconcile(&owner, &runtime::ListenerInterfaces::read(profile))
                .await;
        }
        listeners.shutdown().await;
    });
    Ok((runtime, listener_task))
}

async fn bind_http_listeners(
    addresses: &BTreeSet<Ipv4Addr>,
    ports: RangeInclusive<u16>,
) -> anyhow::Result<(u16, BTreeMap<Ipv4Addr, TcpListener>)> {
    let local = Ipv4Addr::LOCALHOST;
    let mut best: Option<(u16, BTreeMap<Ipv4Addr, TcpListener>)> = None;
    let mut last_error = None;
    for candidate in ports.clone() {
        let loopback = match TcpListener::bind((local, candidate)).await {
            Ok(listener) => listener,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        let port = loopback.local_addr()?.port();
        let mut sockets = BTreeMap::from([(local, loopback)]);
        for &ip in addresses.iter().filter(|&&ip| ip != local) {
            if let Ok(listener) = TcpListener::bind((ip, port)).await {
                sockets.insert(ip, listener);
            }
        }
        if addresses.iter().all(|ip| sockets.contains_key(ip)) {
            return Ok((port, sockets));
        }
        // Keep the sockets for the best port bound until startup takes ownership of them.
        if best
            .as_ref()
            .is_none_or(|(_, bound)| sockets.len() > bound.len())
        {
            best = Some((port, sockets));
        }
    }
    if let Some(bound) = best {
        return Ok(bound);
    }
    let error = last_error
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "没有候选端口"));
    Err(error).context(HttpPortsUnavailable(ports))
}

impl Listeners {
    async fn start(
        data_dir: PathBuf,
        static_root: PathBuf,
        version: String,
        ports: RangeInclusive<u16>,
        addresses: &BTreeSet<Ipv4Addr>,
        profile: runtime::NodeProfile,
        make_control: impl FnOnce(Arc<runtime::NodeRuntime>) -> Arc<ControlPlane>,
    ) -> anyhow::Result<(Self, Arc<runtime::NodeRuntime>)> {
        let local = Ipv4Addr::LOCALHOST;
        let (http_port, http) = bind_http_listeners(addresses, ports).await?;
        let https = TcpListener::bind((local, 0))
            .await
            .context("无法监听本机 HTTPS")?;
        let https_port = https.local_addr()?.port();
        let certificate_addresses = addresses.iter().copied().collect::<Vec<_>>();
        let runtime =
            runtime::NodeRuntime::new_with_profile(data_dir.clone(), http_port, version, profile)?;
        let ca = MobileCa::load(&data_dir)?;
        let (certificate, key) = ca.issue(&certificate_addresses)?;
        let config = RustlsConfig::from_pem(certificate, key).await?;
        runtime.set_mobile_ca(ca.certificate_path.clone(), ca.fingerprint.clone());
        let control = make_control(runtime.clone());
        let app = server::router_with_control(runtime.clone(), static_root, control);
        #[cfg(all(feature = "node-cli", not(target_os = "android")))]
        let app = app.layer(axum::Extension(server::AgentLocalHttps(https_port)));
        let http = http
            .into_iter()
            .map(|(ip, socket)| Ok((ip, serve_listener(socket, app.clone(), None)?)))
            .collect::<io::Result<_>>()?;
        let listeners = Self {
            http,
            https: BTreeMap::from([(
                local,
                serve_listener(https, app.clone(), Some(config.clone()))?,
            )]),
            failed_binds: BTreeSet::new(),
            last_candidates: addresses.clone(),
            last_network_rebind_generation: runtime.network_rebind_generation(),
            http_port,
            https_port,
            tls: config,
            certificate_addresses: addresses.clone(),
            ca,
            app,
        };
        Ok((listeners, runtime))
    }

    async fn reconcile(
        &mut self,
        runtime: &runtime::NodeRuntime,
        interfaces: &runtime::ListenerInterfaces,
    ) {
        let candidates = &interfaces.candidates;
        let generation = runtime.network_rebind_generation();
        if runtime.is_android_profile()
            && (&self.last_candidates != candidates
                || self.last_network_rebind_generation != generation)
        {
            self.restart_network_listeners().await;
        }
        self.last_candidates = candidates.clone();
        self.last_network_rebind_generation = generation;
        self.failed_binds.retain(|(ip, _)| candidates.contains(ip));
        reconcile_port(
            &mut self.http,
            &mut self.failed_binds,
            candidates,
            self.http_port,
            &self.app,
            None,
        )
        .await;

        let active = self.http.keys().copied().collect::<BTreeSet<_>>();
        if !active.is_subset(&self.certificate_addresses) {
            match self.reload_certificate(&active).await {
                Ok(()) => self.certificate_addresses = active.clone(),
                Err(error) => eprintln!("更新手机 HTTPS 证书失败：{error:#}"),
            }
        }
        let certified = active
            .intersection(&self.certificate_addresses)
            .copied()
            .collect();
        reconcile_port(
            &mut self.https,
            &mut self.failed_binds,
            &certified,
            self.https_port,
            &self.app,
            Some(&self.tls),
        )
        .await;
        runtime.set_listening_addresses(
            &active,
            self.https.keys().copied(),
            self.https_port,
            interfaces,
        );
    }

    /// Android 的进程网络绑定只对绑定变化之后创建的 socket 生效。
    /// 当 VPN 或局域网接口出现/消失时重建非回环监听，
    /// 让入站 HTTP/WS 流量跟随
    /// 新选中的物理网络。
    async fn restart_network_listeners(&mut self) {
        let local = Ipv4Addr::LOCALHOST;
        let mut stopping = Vec::new();
        for listeners in [&mut self.http, &mut self.https] {
            let loopback = listeners.remove(&local);
            stopping.extend(std::mem::take(listeners).into_values());
            if let Some(listener) = loopback {
                listeners.insert(local, listener);
            }
        }
        self.failed_binds.retain(|(ip, _)| *ip == local);
        Self::stop_listeners(stopping).await;
    }

    async fn shutdown(self) {
        Self::stop_listeners(self.http.into_values().chain(self.https.into_values())).await;
    }

    async fn stop_listeners(stopping: impl IntoIterator<Item = Listener>) {
        let mut listeners: Vec<_> = stopping.into_iter().collect();
        for listener in &listeners {
            listener.handle.graceful_shutdown(Some(SHUTDOWN_TIMEOUT));
        }
        for listener in &mut listeners {
            let _ = (&mut listener.task).await;
        }
    }

    async fn reload_certificate(&self, addresses: &BTreeSet<Ipv4Addr>) -> anyhow::Result<()> {
        let addresses = addresses.iter().copied().collect::<Vec<_>>();
        let (certificate, key) = self.ca.issue(&addresses)?;
        self.tls.reload_from_pem(certificate, key).await?;
        Ok(())
    }
}

async fn reconcile_port(
    listeners: &mut BTreeMap<Ipv4Addr, Listener>,
    failed_binds: &mut BTreeSet<(Ipv4Addr, u16)>,
    addresses: &BTreeSet<Ipv4Addr>,
    port: u16,
    app: &Router,
    tls: Option<&RustlsConfig>,
) {
    listeners.retain(|ip, listener| addresses.contains(ip) && !listener.task.is_finished());
    for &ip in addresses {
        if let std::collections::btree_map::Entry::Vacant(entry) = listeners.entry(ip) {
            let bind = TcpListener::bind((ip, port))
                .await
                .and_then(|socket| serve_listener(socket, app.clone(), tls.cloned()));
            match bind {
                Ok(listener) => {
                    failed_binds.remove(&(ip, port));
                    entry.insert(listener);
                }
                Err(error) => {
                    if failed_binds.insert((ip, port)) {
                        eprintln!("监听 {ip}:{port} 失败，将重试：{error}");
                    }
                }
            }
        }
    }
}

fn serve_listener(
    listener: TcpListener,
    app: Router,
    tls: Option<RustlsConfig>,
) -> io::Result<Listener> {
    let address = listener.local_addr()?;
    let listener = listener.into_std()?;
    let handle = axum_server::Handle::new();
    // 明文与 TLS 的 axum-server 类型不同，只有 server 构造与 future 类型分叉。
    match tls {
        Some(config) => {
            #[cfg(all(feature = "node-cli", not(target_os = "android")))]
            let app = app.layer(axum::Extension(crate::server::AgentTls));
            let future = axum_server::from_tcp_rustls(listener, config)?
                .handle(handle.clone())
                .serve(app.into_make_service_with_connect_info::<SocketAddr>());
            Ok(serve(address, handle, future))
        }
        None => {
            let future = axum_server::from_tcp(listener)?
                .handle(handle.clone())
                .serve(app.into_make_service_with_connect_info::<SocketAddr>());
            Ok(serve(address, handle, future))
        }
    }
}

fn serve(
    address: SocketAddr,
    handle: axum_server::Handle<SocketAddr>,
    future: impl Future<Output = io::Result<()>> + Send + 'static,
) -> Listener {
    let task = tokio::spawn(async move {
        if let Err(error) = future.await {
            eprintln!("监听 {address} 已停止：{error}");
        }
    });
    Listener { handle, task }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NodeInfo;
    use crate::runtime::NodeProfile;

    async fn consecutive_listeners(ip: Ipv4Addr) -> (TcpListener, TcpListener) {
        for _ in 0..16 {
            // Keep released test ports away from concurrent ephemeral test listeners.
            let port = rand::random_range(20000..30000);
            if let Ok(first) = TcpListener::bind((ip, port)).await {
                if let Ok(second) = TcpListener::bind((ip, port + 1)).await {
                    return (first, second);
                }
            }
        }
        panic!("no consecutive test ports available on {ip}");
    }

    #[tokio::test]
    async fn http_port_selection_uses_a_backup_and_reports_range_exhaustion() {
        let local = Ipv4Addr::LOCALHOST;
        let (occupied, backup) = consecutive_listeners(local).await;
        let first = occupied.local_addr().unwrap().port();
        let last = backup.local_addr().unwrap().port();
        let addresses = BTreeSet::from([local]);
        let error = bind_http_listeners(&addresses, first..=last)
            .await
            .expect_err("the whole range is occupied");
        assert!(error.is::<HttpPortsUnavailable>());
        assert!(error.to_string().contains(&format!("{first}–{last}")));

        drop(backup);
        let (port, listeners) = bind_http_listeners(&addresses, first..=last)
            .await
            .expect("bind the backup port");
        assert_eq!(port, last);
        assert_eq!(listeners[&local].local_addr().unwrap().port(), port);
    }

    #[tokio::test]
    async fn http_port_selection_checks_conflicts_on_network_interfaces() {
        let Some(ip) = runtime::bind_addresses()
            .into_iter()
            .find(|ip| !ip.is_loopback())
        else {
            return;
        };
        let local = Ipv4Addr::LOCALHOST;
        let (occupied, backup) = consecutive_listeners(ip).await;
        let first = occupied.local_addr().unwrap().port();
        let last = backup.local_addr().unwrap().port();
        let addresses = BTreeSet::from([local, ip]);
        drop(backup);
        let (port, listeners) = bind_http_listeners(&addresses, first..=last)
            .await
            .expect("bind the backup port on both interfaces");
        assert_eq!(port, last);
        assert_eq!(listeners.len(), 2);
        assert_eq!(listeners[&ip].local_addr().unwrap().port(), port);
    }

    #[cfg(all(feature = "node-cli", not(target_os = "android")))]
    #[tokio::test]
    async fn agent_loopback_https_port_is_available_without_network_addresses() {
        let path = tempfile::tempdir().unwrap();
        let profile = NodeProfile::current();
        let interfaces = runtime::ListenerInterfaces::from_interfaces(profile, []);
        let (mut listeners, runtime) = Listeners::start(
            path.path().into(),
            path.path().into(),
            "test".into(),
            0..=0,
            &interfaces.candidates,
            profile,
            ControlPlane::runtime_only,
        )
        .await
        .unwrap();
        listeners.reconcile(&runtime, &interfaces).await;
        assert!(runtime.node_info().mobile_addresses.is_empty());

        let url = format!(
            "http://127.0.0.1:{}{}",
            listeners.http_port,
            crate::agent::LOCAL_HTTPS
        );
        let client = runtime::node_http_client().build().unwrap();
        let request = || {
            client
                .get(&url)
                .header(crate::model::TARGET_HEADER, runtime.node_id())
        };
        assert_eq!(
            request().send().await.unwrap().json::<u16>().await.unwrap(),
            listeners.https_port
        );
        assert_eq!(
            request()
                .header(reqwest::header::ORIGIN, "http://tauri.localhost")
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::FORBIDDEN
        );
        listeners.shutdown().await;
    }

    #[tokio::test]
    async fn new_interface_is_retried_served_and_removed_without_restarting() {
        let local = Ipv4Addr::LOCALHOST;
        let Some(ip) = runtime::bind_addresses()
            .into_iter()
            .find(|ip| !ip.is_loopback())
        else {
            return;
        };
        let path =
            std::env::temp_dir().join(format!("meshshare-listeners-{}", uuid::Uuid::new_v4()));
        let local_only = runtime::ListenerInterfaces::from_interfaces(NodeProfile::Android, []);
        let with_network = runtime::ListenerInterfaces::from_interfaces(
            NodeProfile::Android,
            [("wlan0".into(), ip.into())],
        );
        let (mut listeners, runtime) = Listeners::start(
            path.clone(),
            path.clone(),
            "test".into(),
            0..=0,
            &local_only.candidates,
            NodeProfile::Android,
            ControlPlane::runtime_only,
        )
        .await
        .expect("start listeners");
        listeners.reconcile(&runtime, &local_only).await;
        assert!(runtime.mobile_access_info().bootstrap_urls.is_empty());
        assert!(runtime.mobile_access_info().secure_urls.is_empty());

        let http_port = listeners.http_port;
        let https_port = listeners.https_port;
        let occupied = TcpListener::bind((ip, http_port))
            .await
            .expect("occupy the new interface's HTTP port");
        listeners.reconcile(&runtime, &with_network).await;
        assert!(runtime.node_info().addresses.is_empty());
        drop(occupied);

        let ca = std::fs::read(runtime.mobile_ca_path().expect("local CA")).expect("read local CA");
        let fingerprint = runtime.mobile_access_info().ca_fingerprint;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_pem(&ca).expect("parse local CA"))
            .build()
            .expect("build trust-checked client");
        listeners.reconcile(&runtime, &with_network).await;
        for base in [
            format!("http://{ip}:{http_port}"),
            format!("https://{ip}:{https_port}"),
        ] {
            let info = client
                .get(format!("{base}/api/v1/info"))
                .send()
                .await
                .expect("connect to the new interface")
                .error_for_status()
                .expect("get node info")
                .json::<NodeInfo>()
                .await
                .expect("decode node info");
            assert_eq!(info.addresses[0].address, ip.to_string());
            assert_eq!(info.mobile_addresses[0].address, ip.to_string());
        }
        assert_eq!(runtime.mobile_access_info().ca_fingerprint, fingerprint);

        let original_http = listeners.http[&ip].task.id();
        let original_https = listeners.https[&ip].task.id();
        let original_loopback = listeners.http[&local].task.id();
        runtime.request_network_rebind();
        listeners.reconcile(&runtime, &with_network).await;
        assert_ne!(listeners.http[&ip].task.id(), original_http);
        assert_ne!(listeners.https[&ip].task.id(), original_https);
        assert_eq!(listeners.http[&local].task.id(), original_loopback);

        listeners.reconcile(&runtime, &local_only).await;
        assert!(runtime.mobile_access_info().bootstrap_urls.is_empty());
        assert!(runtime.mobile_access_info().secure_urls.is_empty());
        assert!(!listeners.http.contains_key(&ip));
        assert!(!listeners.https.contains_key(&ip));
        client
            .get(format!("http://{local}:{http_port}/api/v1/info"))
            .send()
            .await
            .expect("local HTTP is still listening")
            .error_for_status()
            .expect("local node is still serving");
        drop(listeners);
        let _ = std::fs::remove_dir_all(path);
    }
}
