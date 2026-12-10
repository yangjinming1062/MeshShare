use super::{is_due, UpdateInstallGuard, UpdateState, UpdateStatus};
use crate::clock::now_millis;
use crate::runtime::{NodeRuntime, UpdateFrequency};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::Notify;

const UPDATE_STATUS_EVENT: &str = "update-status";
const CHECK_RETRY_MS: i64 = 60 * 60 * 1000;
const ACTIVE_TRANSFER_RETRY_MS: i64 = 15 * 60 * 1000;
#[cfg(target_os = "linux")]
const AUTHORIZATION_RETRY_MS: i64 = 24 * 60 * 60 * 1000;
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

pub struct UpdateCoordinator {
    app: AppHandle,
    runtime: Arc<NodeRuntime>,
    notify: Notify,
    manual_requested: AtomicBool,
    busy: AtomicBool,
    status: Mutex<UpdateStatus>,
}

impl UpdateCoordinator {
    pub fn new(app: AppHandle, runtime: Arc<NodeRuntime>) -> Arc<Self> {
        let current_version = app.package_info().version.to_string();
        Arc::new(Self {
            app,
            runtime,
            notify: Notify::new(),
            manual_requested: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            status: Mutex::new(UpdateStatus::new(
                current_version,
                if cfg!(debug_assertions) {
                    UpdateState::Unavailable
                } else {
                    UpdateState::Idle
                },
            )),
        })
    }

    pub fn start(self: &Arc<Self>) {
        if cfg!(debug_assertions) {
            return;
        }
        tauri::async_runtime::spawn(self.clone().run());
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.lock().clone()
    }

    fn frequency(&self) -> UpdateFrequency {
        self.runtime.update_settings().0
    }

    pub fn set_frequency(&self, frequency: UpdateFrequency) -> Result<(), String> {
        self.runtime
            .set_update_frequency(frequency)
            .map_err(|error| format!("保存自动更新设置失败：{error}"))?;
        self.notify.notify_one();
        if frequency == UpdateFrequency::Disabled && !self.busy.load(Ordering::SeqCst) {
            self.set_status(UpdateState::Disabled, None, None);
        }
        Ok(())
    }

    pub fn request_manual_check(&self) -> Result<(), String> {
        if cfg!(debug_assertions) {
            return Err("开发构建不执行自动更新检查".to_string());
        }
        if self.busy.load(Ordering::SeqCst) {
            return Err("更新检查正在进行中".to_string());
        }
        self.manual_requested.store(true, Ordering::SeqCst);
        self.set_status(UpdateState::Checking, None, None);
        self.notify.notify_one();
        Ok(())
    }

    async fn run(self: Arc<Self>) {
        let mut retry_at_ms = None;
        while !self.runtime.stopping.load(Ordering::SeqCst) {
            let (frequency, last_checked_at_ms, pending_version) = self.runtime.update_settings();
            let manual = self.manual_requested.load(Ordering::SeqCst);
            if is_due(
                frequency,
                last_checked_at_ms,
                pending_version.is_some(),
                retry_at_ms,
                now_millis(),
                manual,
            ) {
                self.busy.store(true, Ordering::SeqCst);
                let result = self.check_and_maybe_install().await;
                self.busy.store(false, Ordering::SeqCst);
                let delay = match result {
                    CheckResult::RetryLater => Some(CHECK_RETRY_MS),
                    CheckResult::Deferred => Some(ACTIVE_TRANSFER_RETRY_MS),
                    #[cfg(target_os = "linux")]
                    CheckResult::NeedsAuthorization => Some(AUTHORIZATION_RETRY_MS),
                    CheckResult::Completed => None,
                };
                retry_at_ms = delay.map(|ms| now_millis().saturating_add(ms));
                continue;
            }

            // 保留关闭自动检查后的手动检查结果。
            if frequency == UpdateFrequency::Disabled
                && self.status.lock().state == UpdateState::Idle
            {
                self.set_status(UpdateState::Disabled, None, None);
            }
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    async fn check_and_maybe_install(&self) -> CheckResult {
        let manual = self.manual_requested.swap(false, Ordering::SeqCst);
        if self.automatic_check_cancelled(manual) {
            return CheckResult::Completed;
        }

        self.set_status(UpdateState::Checking, None, None);
        let check = async {
            self.app
                .updater_builder()
                .timeout(CHECK_TIMEOUT)
                .build()?
                .check()
                .await
        };
        let update = match check.await {
            Ok(update) => update,
            Err(error) => return self.record_check_error(error),
        };
        let checked_at_ms = now_millis();

        let Some(mut update) = update else {
            if let Err(error) = self
                .runtime
                .set_update_check_state(Some(checked_at_ms), None)
            {
                self.set_error(format!("保存更新检查状态失败：{error}"));
                return CheckResult::RetryLater;
            }
            self.set_status(UpdateState::UpToDate, None, None);
            return CheckResult::Completed;
        };

        // 清单使用短超时，大安装包下载保留普通流式请求的时限。
        update.timeout = None;
        // 检查过程中用户可能关闭了自动更新。
        if self.automatic_check_cancelled(manual) {
            return CheckResult::Completed;
        }

        let version = &update.version;
        if let Err(error) = self
            .runtime
            .set_update_check_state(Some(checked_at_ms), Some(version.clone()))
        {
            self.set_error(format!("保存待更新状态失败：{error}"));
            return CheckResult::RetryLater;
        }
        self.set_status(UpdateState::Available, Some(version.clone()), None);

        if self.runtime.update_has_active_work() {
            return self.defer_install(version);
        }

        if self.automatic_check_cancelled(manual) {
            return CheckResult::Completed;
        }

        self.set_status(UpdateState::Downloading, Some(version.clone()), None);
        let bytes = match update
            .download(
                |chunk_length, content_length| {
                    self.update_status(|status| {
                        status.downloaded_bytes =
                            status.downloaded_bytes.saturating_add(chunk_length as u64);
                        status.content_length = content_length.or(status.content_length);
                    });
                },
                || {},
            )
            .await
        {
            Ok(bytes) => bytes,
            Err(error) => {
                return self.handle_install_error(error, checked_at_ms, version);
            }
        };

        if self.automatic_check_cancelled(manual) {
            return CheckResult::Completed;
        }

        let Some(install_guard) = UpdateInstallGuard::acquire(&self.runtime) else {
            return self.defer_install(version);
        };

        self.set_status(UpdateState::Installing, Some(version.clone()), None);
        #[cfg(target_os = "linux")]
        let installed = if let Some(package) = crate::linux::update::system_package() {
            self.set_status(
                UpdateState::Installing,
                Some(version.clone()),
                Some("请在系统授权对话框中确认安装更新".to_string()),
            );
            match crate::linux::update::install(package, bytes).await {
                crate::linux::update::Outcome::Installed => Ok(()),
                crate::linux::update::Outcome::NeedsAuthorization(reason) => {
                    drop(install_guard);
                    self.set_status(
                        UpdateState::NeedsAuthorization,
                        Some(version.clone()),
                        Some(reason.to_owned()),
                    );
                    return CheckResult::NeedsAuthorization;
                }
                crate::linux::update::Outcome::Failed(message) => {
                    drop(install_guard);
                    return self.record_error(message, checked_at_ms, None);
                }
            }
        } else {
            update.install(&bytes)
        };
        #[cfg(not(target_os = "linux"))]
        let installed = update.install(&bytes);

        if let Err(error) = installed {
            drop(install_guard);
            return self.handle_install_error(error, checked_at_ms, version);
        }
        let _ = self
            .runtime
            .set_update_check_state(Some(checked_at_ms), None);
        self.set_status(
            UpdateState::Installing,
            Some(version.clone()),
            Some("更新已安装，正在重启".to_string()),
        );
        self.app.restart()
    }

    fn defer_install(&self, version: &str) -> CheckResult {
        self.set_status(
            UpdateState::Deferred,
            Some(version.to_owned()),
            Some("等待活动文件传输和终端会话结束".to_string()),
        );
        CheckResult::Deferred
    }

    fn set_error(&self, error: String) {
        self.set_status(UpdateState::Error, None, Some(error));
    }

    fn automatic_check_cancelled(&self, manual: bool) -> bool {
        let disabled = !manual && self.frequency() == UpdateFrequency::Disabled;
        if disabled {
            self.set_status(UpdateState::Disabled, None, None);
        }
        disabled
    }

    fn record_check_error(&self, error: tauri_plugin_updater::Error) -> CheckResult {
        let message = describe_update_error(&error);
        if should_retry_check_error(&error) {
            self.set_error(message);
            return CheckResult::RetryLater;
        }
        self.record_error(message, now_millis(), None)
    }

    fn handle_install_error(
        &self,
        error: tauri_plugin_updater::Error,
        checked_at_ms: i64,
        version: &str,
    ) -> CheckResult {
        let pending = should_retry_install_error(&error).then(|| version.to_owned());
        self.record_error(describe_update_error(&error), checked_at_ms, pending)
    }

    fn record_error(
        &self,
        mut message: String,
        checked_at_ms: i64,
        pending: Option<String>,
    ) -> CheckResult {
        let mut retry = pending.is_some();
        if let Err(error) = self
            .runtime
            .set_update_check_state(Some(checked_at_ms), pending)
        {
            message.push_str(&format!("；保存失败的更新状态出错：{error}"));
            retry = true;
        }
        self.set_error(message);
        if retry {
            CheckResult::RetryLater
        } else {
            CheckResult::Completed
        }
    }

    fn set_status(
        &self,
        state: UpdateState,
        available_version: Option<String>,
        error: Option<String>,
    ) {
        self.update_status(|status| status.mark(state, available_version, error));
    }

    fn update_status(&self, change: impl FnOnce(&mut UpdateStatus)) {
        let status = {
            let mut status = self.status.lock();
            change(&mut status);
            status.clone()
        };
        let _ = self.app.emit(UPDATE_STATUS_EVENT, status);
    }
}

fn should_retry_install_error(error: &tauri_plugin_updater::Error) -> bool {
    matches!(
        error,
        tauri_plugin_updater::Error::Reqwest(_) | tauri_plugin_updater::Error::Network(_)
    )
}

fn should_retry_check_error(error: &tauri_plugin_updater::Error) -> bool {
    matches!(
        error,
        tauri_plugin_updater::Error::Reqwest(_)
            | tauri_plugin_updater::Error::Io(_)
            | tauri_plugin_updater::Error::Network(_)
            | tauri_plugin_updater::Error::Tauri(_)
    )
}

fn describe_update_error(error: &tauri_plugin_updater::Error) -> String {
    let mut message = error.to_string();
    if let Some(cause) = deepest_source(error) {
        if !cause.is_empty() && !message.contains(&cause) {
            message.push('：');
            message.push_str(&cause);
        }
    }
    if let Some(hint) = update_error_hint(error) {
        message.push('（');
        message.push_str(hint);
        message.push('）');
    }
    message
}

fn deepest_source(mut error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut deepest = None;
    while let Some(cause) = error.source() {
        deepest = Some(cause.to_string());
        error = cause;
    }
    deepest
}

fn update_error_hint(error: &tauri_plugin_updater::Error) -> Option<&'static str> {
    match error {
        tauri_plugin_updater::Error::Reqwest(inner) if inner.is_timeout() => {
            Some("连接 GitHub 超时，请检查网络或代理设置")
        }
        tauri_plugin_updater::Error::Reqwest(_) => {
            Some("无法访问 GitHub，请检查网络、DNS 或代理设置")
        }
        tauri_plugin_updater::Error::ReleaseNotFound => {
            Some("未获取到稳定版更新清单，请确认能访问 GitHub 后重试")
        }
        tauri_plugin_updater::Error::Network(_) => Some("更新包下载失败，请检查网络或稍后重试"),
        _ => None,
    }
}

enum CheckResult {
    Completed,
    RetryLater,
    Deferred,
    #[cfg(target_os = "linux")]
    NeedsAuthorization,
}
