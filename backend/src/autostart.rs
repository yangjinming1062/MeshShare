use anyhow::{Context, Result};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use crate::linux::autostart as platform;
#[cfg(target_os = "macos")]
use crate::macos::autostart as platform;
#[cfg(target_os = "windows")]
use crate::windows::autostart as platform;

#[cfg(not(target_os = "android"))]
pub const AUTOSTART_ARGUMENT: &str = "--meshshare-autostart";

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) const APP_NAME: &str = "MeshShare";

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) use platform::{disable, is_enabled};

/// 按目标状态注册或移除登录项，调用方负责失败时回滚配置。
pub(crate) fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        enable(&std::env::current_exe().context("无法获取当前程序路径")?)
    } else {
        disable()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use platform::enable;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn enable(executable: &Path) -> Result<()> {
    let (entry, script) = platform::paths()?;
    let argument = script.to_str().context("自启动脚本路径不是有效的 UTF-8")?;
    atomic_write(&script, &wrapper_script(executable, &entry))?;
    atomic_write(&entry, &platform::entry_contents(argument))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn disable() -> Result<()> {
    let (entry, script) = platform::paths()?;
    crate::fsutil::remove_file_if_exists(&entry)?;
    Ok(crate::fsutil::remove_file_if_exists(&script)?)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn is_enabled() -> Result<bool> {
    let (entry, script) = platform::paths()?;
    Ok(entry.exists() && script.exists())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use anyhow::Result;
    use std::path::Path;

    pub fn enable(_: &Path) -> Result<()> {
        anyhow::bail!("当前平台不支持开机自启动")
    }

    pub fn disable() -> Result<()> {
        anyhow::bail!("当前平台不支持开机自启动")
    }

    pub fn is_enabled() -> Result<bool> {
        anyhow::bail!("当前平台不支持开机自启动")
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn atomic_write(path: &Path, contents: &str) -> Result<()> {
    let parent = path.parent().context("自启动配置路径没有父目录")?;
    std::fs::create_dir_all(parent)?;
    crate::fsutil::atomic_write(path, contents.as_bytes())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn home_directory() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("无法确定当前用户主目录")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn shell_single_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// Linux 与 macOS 共用的启动脚本：可执行文件已被移动或删除时自清理登录项。
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wrapper_script(executable: &Path, autostart_file: &Path) -> String {
    format!(
        "#!/bin/sh\nset -eu\nexecutable={executable}\nautostart_file={autostart_file}\nif [ -x \"$executable\" ]; then\n  exec \"$executable\" {argument}\nfi\nrm -f \"$autostart_file\" \"$0\"\n",
        executable = shell_single_quote(executable),
        autostart_file = shell_single_quote(autostart_file),
        argument = AUTOSTART_ARGUMENT,
    )
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn shell_script_paths_escape_single_quotes() {
    assert_eq!(
        shell_single_quote(Path::new("/tmp/Mesh Share/o'h")),
        "'/tmp/Mesh Share/o'\\''h'"
    );
}
