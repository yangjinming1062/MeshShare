use crate::runtime::NodeRuntime;
use serde::{Deserialize, Serialize};

#[cfg(all(feature = "gui", not(target_os = "android")))]
mod desktop;
#[cfg(all(feature = "gui", not(target_os = "android")))]
pub(crate) use desktop::UpdateCoordinator;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Unavailable,
    Disabled,
    Idle,
    Checking,
    Available,
    Deferred,
    Downloading,
    Installing,
    UpToDate,
    NeedsAuthorization,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub state: UpdateState,
    pub current_version: String,
    pub available_version: Option<String>,
    pub downloaded_bytes: u64,
    pub content_length: Option<u64>,
    pub error: Option<String>,
}

#[cfg(any(
    all(feature = "gui", not(target_os = "android")),
    all(feature = "headless", target_os = "linux")
))]
impl UpdateStatus {
    pub(super) fn new(current_version: String, state: UpdateState) -> Self {
        Self {
            state,
            current_version,
            available_version: None,
            downloaded_bytes: 0,
            content_length: None,
            error: None,
        }
    }

    pub(super) fn mark(
        &mut self,
        state: UpdateState,
        version: Option<String>,
        error: Option<String>,
    ) {
        self.state = state;
        self.available_version = version;
        self.downloaded_bytes = 0;
        self.content_length = None;
        self.error = error;
    }
}

#[cfg(any(
    all(feature = "gui", not(target_os = "android")),
    all(feature = "headless", target_os = "linux")
))]
pub(super) fn is_due(
    frequency: crate::runtime::UpdateFrequency,
    last_checked_at_ms: Option<i64>,
    pending: bool,
    retry_at_ms: Option<i64>,
    now_ms: i64,
    manual: bool,
) -> bool {
    if manual || frequency == crate::runtime::UpdateFrequency::Disabled {
        return manual;
    }
    if let Some(retry_at_ms) = retry_at_ms {
        return now_ms >= retry_at_ms;
    }
    pending
        || last_checked_at_ms.is_none_or(|at| {
            frequency
                .period_ms()
                .is_some_and(|period| now_ms.saturating_sub(at) >= period)
        })
}

pub(crate) struct UpdateInstallGuard<'a> {
    runtime: &'a NodeRuntime,
}

impl<'a> UpdateInstallGuard<'a> {
    pub(crate) fn acquire(runtime: &'a NodeRuntime) -> Option<Self> {
        runtime.begin_update_install().then(|| Self { runtime })
    }
}

impl Drop for UpdateInstallGuard<'_> {
    fn drop(&mut self) {
        self.runtime.end_update_install();
    }
}

#[cfg(all(
    test,
    any(
        all(feature = "gui", not(target_os = "android")),
        all(feature = "headless", target_os = "linux")
    )
))]
mod tests {
    use super::is_due;
    use crate::runtime::UpdateFrequency::{Daily, Disabled, Weekly};

    #[test]
    fn schedule_honors_frequency_pending_updates_and_manual_requests() {
        let day = 24 * 60 * 60 * 1000;
        for (frequency, period) in [(Daily, day), (Weekly, 7 * day)] {
            assert!(!is_due(frequency, Some(0), false, None, period - 1, false));
            assert!(is_due(frequency, Some(0), false, None, period, false));
        }
        assert!(!is_due(Disabled, None, true, None, 0, false));
        assert!(is_due(Disabled, None, true, Some(20), 0, true));
        assert!(is_due(Weekly, Some(10), true, None, 11, false));
        assert!(!is_due(Weekly, Some(10), true, Some(20), 19, false));
        assert!(is_due(Weekly, Some(10), true, Some(20), 20, false));
    }
}
