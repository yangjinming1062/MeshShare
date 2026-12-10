use super::*;
use anyhow::Context;
use std::path::{Path, PathBuf};

pub(super) const ANDROID_DEFAULT_NODE_NAME: &str = "移动设备";
pub(super) const DESKTOP_DEFAULT_NODE_NAME: &str = "MeshShare 节点";
/// 与对端 `validate_node_info` 的名称上限一致：超长名称会让整个握手消息被丢弃。
pub(super) const MAX_NODE_NAME_BYTES: usize = 256;

pub(super) fn truncate_node_name(name: &str) -> String {
    if name.len() <= MAX_NODE_NAME_BYTES {
        return name.to_string();
    }
    let mut end = MAX_NODE_NAME_BYTES;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

pub(super) fn system_hostname() -> Option<String> {
    hostname::get()
        .ok()
        .and_then(|value| value.into_string().ok())
}

/// 主机名只是系统占位值时不能当设备名：Android 的 net.hostname 默认就是 localhost，
/// 照抄会让每台手机都以同一个名字出现在其他节点的设备列表里。
pub(super) fn is_placeholder_node_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name.is_empty()
        || matches!(
            name.as_str(),
            "localhost" | "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
        )
}

pub(super) fn default_node_name(profile: NodeProfile, hostname: Option<String>) -> String {
    if let Some(name) = hostname.filter(|value| !is_placeholder_node_name(value)) {
        return truncate_node_name(name.trim());
    }
    if profile.is_android() {
        ANDROID_DEFAULT_NODE_NAME.to_string()
    } else {
        DESKTOP_DEFAULT_NODE_NAME.to_string()
    }
}

/// 节点名称以系统设备名为权威：系统名可用时覆盖已保存名称，不可用时保留有效的旧名。
/// 返回是否改写了名称；调用方负责把结果落盘。
pub(super) fn sync_node_name(
    name: &mut String,
    profile: NodeProfile,
    hostname: Option<String>,
) -> bool {
    let resolved = match hostname.filter(|value| !is_placeholder_node_name(value)) {
        Some(hostname) => truncate_node_name(hostname.trim()),
        None if is_placeholder_node_name(name) => default_node_name(profile, None),
        None => return false,
    };
    if name == &resolved {
        return false;
    }
    *name = resolved;
    true
}

pub(super) fn load_or_create_config(
    data_dir: &Path,
    profile: NodeProfile,
) -> anyhow::Result<PersistedConfig> {
    load_or_create_config_with_hostname(data_dir, profile, system_hostname())
}

pub(super) fn load_or_create_config_with_hostname(
    data_dir: &Path,
    profile: NodeProfile,
    hostname: Option<String>,
) -> anyhow::Result<PersistedConfig> {
    let path = data_dir.join("node.json");
    match std::fs::read_to_string(&path) {
        Ok(contents) => {
            let mut config: PersistedConfig = serde_json::from_str(&contents)
                .map_err(|error| anyhow::anyhow!("节点配置文件损坏：{error}"))?;
            anyhow::ensure!(
                config.headless == (profile == NodeProfile::Headless),
                "无界面服务与桌面节点需要分别使用独立的数据目录"
            );
            config.clipboard_history_count = config
                .clipboard_history_count
                .clamp(1, MAX_CLIPBOARD_HISTORY_COUNT);
            config.clipboard_history_days = config
                .clipboard_history_days
                .clamp(1, MAX_CLIPBOARD_HISTORY_DAYS);
            if sync_node_name(&mut config.node_name, profile, hostname) {
                if let Err(error) = persist_config(data_dir, &config) {
                    eprintln!("保存节点名称失败：{error}");
                }
            }
            return Ok(config);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let config = PersistedConfig {
        headless: profile == NodeProfile::Headless,
        node_id: Uuid::new_v4().to_string(),
        node_name: default_node_name(profile, hostname),
        monitor_visible: profile != NodeProfile::Headless,
        monitor_position: None,
        monitor_locked: false,
        autostart_enabled: true,
        update_frequency: UpdateFrequency::default(),
        update_last_checked_at_ms: None,
        pending_update_version: None,
        clipboard_history_mode: ClipboardHistoryMode::default(),
        clipboard_history_count: DEFAULT_CLIPBOARD_HISTORY_COUNT,
        clipboard_history_days: DEFAULT_CLIPBOARD_HISTORY_DAYS,
        receive_mode: ReceiveMode::default(),
        remote_file_access: profile == NodeProfile::Headless,
        receive_directory: None,
        receive_directory_bookmark: None,
    };
    persist_config(data_dir, &config)?;
    Ok(config)
}

#[cfg(target_os = "macos")]
pub(super) fn activate_receive_directory_access(config: &PersistedConfig) -> Option<PathBuf> {
    let bookmark = config.receive_directory_bookmark.as_deref()?;
    match crate::macos::security_scope::activate_bookmark(bookmark) {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("恢复接收目录授权失败：{error}");
            None
        }
    }
}

pub(super) fn is_desktop_temp_file_path(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
        && path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|name| name.contains(".meshshare-") && name.ends_with(".part"))
}

pub(super) fn desktop_temp_marker(data_dir: &Path, path: &Path) -> PathBuf {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    data_dir
        .join(DESKTOP_TEMP_MARKER_DIR)
        .join(format!("{digest:x}.json"))
}

fn cleanup_desktop_temp_file(path: &Path) -> std::io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::other("登记路径不是普通文件"));
    }
    crate::fsutil::remove_file_if_exists(path)
}

const MAX_DESKTOP_TEMP_MARKER_BYTES: u64 = 64 * 1024;

// 无法清理也无法写入逐文件标记的记录保留在旧登记中，下次启动继续处理。
fn migrate_desktop_temp_registry(
    data_dir: &Path,
    remaining: &mut HashSet<PathBuf>,
) -> anyhow::Result<()> {
    use std::io::Read;

    let legacy = data_dir.join("desktop-transfer-temp-files.json");
    let metadata = match std::fs::symlink_metadata(&legacy) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let byte_limit = MAX_DESKTOP_TEMP_MARKER_BYTES * MAX_DESKTOP_TEMP_FILES as u64;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= byte_limit,
        "旧登记文件类型或大小无效"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(&legacy)?
        .take(byte_limit + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= byte_limit, "旧登记超出大小上限");
    let paths: Vec<PathBuf> = if bytes.is_empty() {
        Vec::new()
    } else {
        serde_json::from_slice(&bytes)?
    };
    anyhow::ensure!(paths.len() <= MAX_DESKTOP_TEMP_FILES, "旧登记超出数量上限");

    let mut pending = Vec::new();
    for path in paths {
        if !is_desktop_temp_file_path(&path) {
            eprintln!("忽略无效的旧桌面临时文件登记：{}", path.display());
            pending.push(path);
            continue;
        }
        if remaining.contains(&path) {
            continue;
        }
        let Err(error) = cleanup_desktop_temp_file(&path) else {
            continue;
        };
        eprintln!("清理旧桌面临时文件失败 {}：{error}", path.display());
        match write_migrated_desktop_temp_marker(data_dir, &path, remaining.len()) {
            Ok(()) => {
                remaining.insert(path);
            }
            Err(error) => {
                eprintln!("迁移旧桌面临时文件登记失败 {}：{error:#}", path.display());
                pending.push(path);
            }
        }
    }
    if pending.is_empty() {
        crate::fsutil::remove_file_if_exists(&legacy)?;
    } else {
        crate::fsutil::atomic_write_private(&legacy, &serde_json::to_vec(&pending)?)?;
    }
    Ok(())
}

fn write_migrated_desktop_temp_marker(
    data_dir: &Path,
    path: &Path,
    marker_count: usize,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        marker_count < MAX_DESKTOP_TEMP_FILES,
        "桌面临时文件登记数量已达到上限"
    );
    let marker = desktop_temp_marker(data_dir, path);
    match std::fs::symlink_metadata(&marker) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => anyhow::bail!("旧登记与现有标记冲突：{}", marker.display()),
    }
    let contents = serde_json::to_vec(path)?;
    anyhow::ensure!(
        contents.len() as u64 <= MAX_DESKTOP_TEMP_MARKER_BYTES,
        "旧登记路径超出大小上限"
    );
    crate::fsutil::atomic_write_private(&marker, &contents)
}

pub(super) fn load_and_cleanup_desktop_temp_files(
    data_dir: &Path,
) -> anyhow::Result<HashSet<PathBuf>> {
    let directory = data_dir.join(DESKTOP_TEMP_MARKER_DIR);
    match std::fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    anyhow::ensure!(
        std::fs::symlink_metadata(&directory)?.is_dir(),
        "桌面临时文件登记位置不是目录"
    );

    let mut remaining = HashSet::new();
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let marker = entry.path();
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some((digest, temporary_id)) = name.split_once(".json.tmp-") {
            if digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && Uuid::parse_str(temporary_id).is_ok()
            {
                crate::fsutil::remove_file_if_exists(&marker)?;
            }
            continue;
        }
        if marker.extension().and_then(|value| value.to_str()) != Some("json")
            || entry.metadata()?.len() > MAX_DESKTOP_TEMP_MARKER_BYTES
        {
            continue;
        }
        let path = match serde_json::from_slice::<PathBuf>(&std::fs::read(&marker)?) {
            Ok(path)
                if is_desktop_temp_file_path(&path)
                    && desktop_temp_marker(data_dir, &path) == marker =>
            {
                path
            }
            _ => {
                eprintln!("忽略无效的桌面临时文件登记：{}", marker.display());
                continue;
            }
        };
        match cleanup_desktop_temp_file(&path) {
            Ok(()) => crate::fsutil::remove_file_if_exists(&marker)?,
            Err(error) => {
                eprintln!("清理桌面临时文件失败 {}：{error}", path.display());
                remaining.insert(path);
            }
        }
    }
    if let Err(error) = migrate_desktop_temp_registry(data_dir, &mut remaining) {
        eprintln!("迁移旧桌面临时文件登记失败：{error:#}");
    }
    Ok(remaining)
}

pub(super) fn persist_config(data_dir: &Path, config: &PersistedConfig) -> anyhow::Result<()> {
    crate::fsutil::atomic_write_json(&data_dir.join("node.json"), config)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateFrequency {
    Daily,
    #[default]
    Weekly,
    Disabled,
}

impl UpdateFrequency {
    pub fn period_ms(self) -> Option<i64> {
        match self {
            Self::Daily => Some(24 * 60 * 60 * 1000),
            Self::Weekly => Some(7 * 24 * 60 * 60 * 1000),
            Self::Disabled => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct PersistedConfig {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    headless: bool,
    pub(super) node_id: String,
    pub(super) node_name: String,
    pub(super) monitor_visible: bool,
    pub(super) monitor_position: Option<MonitorPosition>,
    pub(super) monitor_locked: bool,
    pub(super) autostart_enabled: bool,
    pub(super) update_frequency: UpdateFrequency,
    pub(super) update_last_checked_at_ms: Option<i64>,
    pub(super) pending_update_version: Option<String>,
    pub(super) clipboard_history_mode: ClipboardHistoryMode,
    pub(super) clipboard_history_count: usize,
    pub(super) clipboard_history_days: u32,
    pub(super) receive_mode: ReceiveMode,
    pub(super) receive_directory: Option<String>,
    /// 所选接收目录的 macOS 安全作用域书签。
    /// 其他平台保持未设置，继续使用 path 字段。
    pub(super) receive_directory_bookmark: Option<Vec<u8>>,
    /// 是否允许其他设备在远程管理中浏览本机目录并选择发送。
    remote_file_access: bool,
}

/// 界面使用的接收设置：配置保留规范化路径，展示时去掉 Windows 扩展长度前缀。
fn receive_settings_view(config: &PersistedConfig) -> ReceiveSettings {
    ReceiveSettings {
        mode: config.receive_mode,
        default_path: config
            .receive_directory
            .as_deref()
            .map(|path| crate::fsutil::display_absolute_path(Path::new(path))),
    }
}

pub(super) fn history_settings(config: &PersistedConfig) -> ClipboardHistorySettings {
    ClipboardHistorySettings {
        mode: config.clipboard_history_mode,
        count: config.clipboard_history_count,
        days: config.clipboard_history_days,
    }
}

#[cfg(all(feature = "gui", target_os = "windows"))]
pub(crate) struct MonitorPreferences {
    pub(crate) visible: bool,
    pub(crate) locked: bool,
    pub(crate) revision: u64,
}

impl NodeRuntime {
    pub fn monitor_visible(&self) -> bool {
        self.config.lock().monitor_visible
    }

    /// 配置修改统一顺序：锁内改副本，写盘成功后回写内存；写盘失败保持原值。
    fn update_config(
        &self,
        change: impl FnOnce(&mut PersistedConfig) -> anyhow::Result<()>,
    ) -> anyhow::Result<PersistedConfig> {
        let mut config = self.config.lock();
        let mut next = config.clone();
        change(&mut next)?;
        self.save_config(&mut config, next)
    }

    fn save_config(
        &self,
        config: &mut PersistedConfig,
        next: PersistedConfig,
    ) -> anyhow::Result<PersistedConfig> {
        if *config != next {
            persist_config(&self.data_dir, &next)?;
            config.clone_from(&next);
        }
        Ok(next)
    }

    fn update_monitor_config(
        &self,
        change: impl FnOnce(&mut PersistedConfig) -> bool,
    ) -> anyhow::Result<bool> {
        let mut config = self.config.lock();
        let mut next = config.clone();
        if !change(&mut next) {
            return Ok(false);
        }
        self.save_config(&mut config, next)?;
        // 窗口设置和代次都在配置锁内读取及提交。
        #[cfg(all(feature = "gui", target_os = "windows"))]
        self.monitor_revision.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    #[cfg(all(feature = "gui", target_os = "windows"))]
    pub(crate) fn monitor_preferences(&self) -> MonitorPreferences {
        let config = self.config.lock();
        MonitorPreferences {
            visible: config.monitor_visible,
            locked: config.monitor_locked,
            revision: self.monitor_revision.load(Ordering::Relaxed),
        }
    }

    #[cfg(all(feature = "gui", target_os = "windows"))]
    pub(crate) fn unlock_monitor_if_current(&self, revision: u64) -> anyhow::Result<bool> {
        self.update_monitor_config(|config| {
            if self.monitor_revision.load(Ordering::Relaxed) != revision
                || !config.monitor_visible
                || !config.monitor_locked
            {
                return false;
            }
            config.monitor_locked = false;
            true
        })
    }

    pub fn set_monitor_visible(&self, visible: bool) -> anyhow::Result<()> {
        self.update_monitor_config(|config| {
            config.monitor_visible = visible;
            true
        })
        .map(|_| ())
    }

    #[cfg(any(test, feature = "gui"))]
    pub fn monitor_locked(&self) -> bool {
        self.config.lock().monitor_locked
    }

    pub fn set_monitor_locked(&self, locked: bool) -> anyhow::Result<()> {
        self.update_monitor_config(|config| {
            config.monitor_locked = locked;
            true
        })
        .map(|_| ())
    }

    #[cfg(any(test, all(feature = "gui", not(target_os = "android"))))]
    pub fn monitor_position(&self) -> Option<MonitorPosition> {
        self.config.lock().monitor_position.clone()
    }

    #[cfg(any(test, all(feature = "gui", not(target_os = "android"))))]
    pub fn set_monitor_position(&self, position: MonitorPosition) -> anyhow::Result<()> {
        self.update_config(|config| {
            config.monitor_position = Some(position);
            Ok(())
        })
        .map(|_| ())
    }

    /// 切换剪贴板同步开关并返回新状态；托盘与控制面共用。
    #[cfg(all(feature = "gui", not(target_os = "android")))]
    pub fn toggle_sync_enabled(&self) -> bool {
        !self.sync_enabled.fetch_xor(true, Ordering::SeqCst)
    }

    pub fn autostart_enabled(&self) -> bool {
        self.config.lock().autostart_enabled
    }

    pub fn set_autostart_enabled(&self, enabled: bool) -> anyhow::Result<()> {
        self.update_config(|config| {
            config.autostart_enabled = enabled;
            Ok(())
        })
        .map(|_| ())
    }

    pub fn remote_file_access(&self) -> bool {
        self.config.lock().remote_file_access
    }

    #[cfg(any(test, feature = "gui"))]
    pub fn set_remote_file_access(&self, enabled: bool) -> anyhow::Result<()> {
        self.update_config(|config| {
            config.remote_file_access = enabled;
            Ok(())
        })
        .map(|_| ())
    }

    pub fn receive_settings(&self) -> ReceiveSettings {
        receive_settings_view(&self.config.lock())
    }

    #[cfg(test)]
    pub fn set_receive_settings(
        &self,
        mode: ReceiveMode,
        directory: Option<PathBuf>,
    ) -> anyhow::Result<ReceiveSettings> {
        self.patch_receive_settings(Some(mode), Some(directory))
    }

    pub fn patch_receive_settings(
        &self,
        mode: Option<ReceiveMode>,
        directory: Option<Option<PathBuf>>,
    ) -> anyhow::Result<ReceiveSettings> {
        anyhow::ensure!(mode.is_some() || directory.is_some(), "请选择接收设置");
        let canonical_directory = directory
            .map(|path| path.as_deref().map(validate_receive_directory).transpose())
            .transpose()?;
        #[cfg(target_os = "macos")]
        let mut activate = None;
        let config = self.update_config(|config| {
            if let Some(mode) = mode {
                config.receive_mode = mode;
            }
            if let Some(directory) = canonical_directory {
                config.receive_directory = directory
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned());
                #[cfg(target_os = "macos")]
                {
                    config.receive_directory_bookmark = directory
                        .as_deref()
                        .and_then(|path| crate::macos::security_scope::create_bookmark(path).ok());
                    activate = config.receive_directory_bookmark.clone();
                }
            }
            if config.receive_mode == ReceiveMode::Auto {
                let directory = config
                    .receive_directory
                    .as_deref()
                    .context("自动接收必须设置默认目录")?;
                validate_receive_directory(Path::new(directory))?;
            }
            Ok(())
        })?;
        #[cfg(target_os = "macos")]
        if let Some(bookmark) = activate {
            if let Err(error) = crate::macos::security_scope::activate_bookmark(&bookmark) {
                eprintln!("激活接收目录授权失败：{error}");
            }
        }
        Ok(receive_settings_view(&config))
    }

    pub(super) fn default_receive_directory(&self) -> Option<PathBuf> {
        let directory = {
            let config = self.config.lock();
            if config.receive_mode != ReceiveMode::Auto {
                return None;
            }
            config.receive_directory.clone()?
        };
        validate_receive_directory(Path::new(&directory)).ok()
    }

    pub fn update_settings(&self) -> (UpdateFrequency, Option<i64>, Option<String>) {
        let config = self.config.lock();
        (
            config.update_frequency,
            config.update_last_checked_at_ms,
            config.pending_update_version.clone(),
        )
    }

    pub fn set_update_frequency(&self, frequency: UpdateFrequency) -> anyhow::Result<()> {
        self.update_config(|config| {
            config.update_frequency = frequency;
            Ok(())
        })
        .map(|_| ())
    }

    #[cfg(any(test, not(target_os = "android")))]
    pub fn set_update_check_state(
        &self,
        checked_at_ms: Option<i64>,
        pending_version: Option<String>,
    ) -> anyhow::Result<()> {
        self.update_config(|config| {
            config.update_last_checked_at_ms = checked_at_ms;
            config.pending_update_version = pending_version;
            Ok(())
        })
        .map(|_| ())
    }

    pub fn clipboard_history_settings(&self) -> ClipboardHistorySettings {
        history_settings(&self.config.lock())
    }

    pub fn set_clipboard_history_settings(
        &self,
        mode: ClipboardHistoryMode,
        value: u64,
    ) -> anyhow::Result<ClipboardHistorySettings> {
        let config = self.update_config(|config| {
            match mode {
                ClipboardHistoryMode::Count => {
                    let count = usize::try_from(value)
                        .ok()
                        .filter(|value| (1..=MAX_CLIPBOARD_HISTORY_COUNT).contains(value))
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "剪贴板历史条数必须在 1 到 {MAX_CLIPBOARD_HISTORY_COUNT} 之间"
                            )
                        })?;
                    config.clipboard_history_count = count;
                }
                ClipboardHistoryMode::Days => {
                    let days = u32::try_from(value)
                        .ok()
                        .filter(|value| (1..=MAX_CLIPBOARD_HISTORY_DAYS).contains(value))
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "剪贴板历史天数必须在 1 到 {MAX_CLIPBOARD_HISTORY_DAYS} 之间"
                            )
                        })?;
                    config.clipboard_history_days = days;
                }
            }
            config.clipboard_history_mode = mode;
            Ok(())
        })?;
        self.prune_clipboard_history();
        Ok(history_settings(&config))
    }
}

pub fn validate_receive_directory(path: &Path) -> anyhow::Result<PathBuf> {
    if !path.is_absolute() {
        anyhow::bail!("接收目录必须是绝对路径");
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!("接收目录必须是实际目录，不能是符号链接");
    }
    Ok(std::fs::canonicalize(path)?)
}
