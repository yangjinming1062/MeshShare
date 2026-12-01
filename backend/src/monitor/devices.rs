use crate::clock::now_millis;
use crate::model::{GpuMemoryKind, HardwareMetrics, METRICS_STALE_AFTER_MS};
use crate::runtime::NodeRuntime;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum MonitorTarget {
    Home,
    Peer { id: String },
    Web { id: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MonitorRowState {
    Home,
    Online,
    Stale,
    Web,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct MonitorMetrics {
    // CPU、GPU、内存、显存，与悬浮条的四列顺序一致。
    pub percentages: [Option<f64>; 4],
    pub download: Option<u64>,
    pub upload: Option<u64>,
}

impl MonitorMetrics {
    fn from_sample(sample: Option<&HardwareMetrics>) -> Self {
        fn ratio(used: Option<u64>, total: Option<u64>) -> Option<f64> {
            Some(used? as f64 / total.filter(|total| *total > 0)? as f64 * 100.0)
        }

        let Some(sample) = sample else {
            return Self::default();
        };
        let gpu = sample
            .gpus
            .iter()
            .filter_map(|gpu| gpu.utilization_percent)
            .filter(|value| value.is_finite())
            .reduce(f32::max);
        let vram = sample
            .gpus
            .iter()
            .filter(|gpu| gpu.memory_kind == GpuMemoryKind::Dedicated)
            .filter_map(|gpu| ratio(gpu.memory_used_bytes, gpu.memory_total_bytes))
            .reduce(f64::max);
        Self {
            percentages: [
                sample.cpu_usage_percent.map(f64::from),
                gpu.map(f64::from),
                ratio(sample.memory_used_bytes, sample.memory_total_bytes),
                vram,
            ]
            .map(|value| {
                value
                    .filter(|value| value.is_finite())
                    .map(|value| value.clamp(0.0, 100.0))
            }),
            download: sample.network_down_bytes_per_sec,
            upload: sample.network_up_bytes_per_sec,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct MonitorDevice {
    pub target: MonitorTarget,
    pub name: String,
    pub platform: String,
    pub state: MonitorRowState,
    pub metrics: MonitorMetrics,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct MonitorDevices {
    pub home: MonitorDevice,
    pub peers: Vec<MonitorDevice>,
}

impl MonitorDevices {
    pub(crate) fn read(runtime: &NodeRuntime) -> Self {
        let now = now_millis();
        let (name, platform) = {
            let node = runtime.node.read();
            (node.node_name.clone(), node.platform.clone())
        };
        let home = MonitorDevice {
            target: MonitorTarget::Home,
            name,
            platform,
            state: MonitorRowState::Home,
            metrics: MonitorMetrics::from_sample(runtime.local_metrics.read().as_ref().filter(
                |sample| now.saturating_sub(sample.sampled_at_ms) <= METRICS_STALE_AFTER_MS,
            )),
        };
        let mut peers = runtime
            .peers
            .read()
            .values()
            .filter(|peer| peer.online)
            .map(|peer| MonitorDevice {
                target: MonitorTarget::Peer {
                    id: peer.node_id.clone(),
                },
                name: peer.node_name.clone(),
                platform: peer.platform.clone(),
                state: if peer.metrics_are_stale(now) {
                    MonitorRowState::Stale
                } else {
                    MonitorRowState::Online
                },
                metrics: MonitorMetrics::from_sample(peer.metrics.as_ref()),
            })
            .collect::<Vec<_>>();
        peers.sort_by_cached_key(|peer| (peer.name.to_lowercase(), peer.target.clone()));
        peers.extend(
            runtime
                .mobile_sessions_snapshot()
                .into_iter()
                .map(|session| MonitorDevice {
                    target: MonitorTarget::Web {
                        id: session.session_id,
                    },
                    name: session.label,
                    platform: String::new(),
                    state: MonitorRowState::Web,
                    metrics: MonitorMetrics::default(),
                }),
        );
        Self { home, peers }
    }

    pub(crate) fn find(&self, target: &MonitorTarget) -> Option<&MonitorDevice> {
        std::iter::once(&self.home)
            .chain(&self.peers)
            .find(|device| device.target == *target)
    }
}
