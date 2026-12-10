//! 通过 polkit 安装已经由 Tauri 验证的 Debian 和 RPM 更新包。

use anyhow::{anyhow, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tauri::utils::{config::BundleType, platform::bundle_type};

pub(crate) enum Outcome {
    Installed,
    NeedsAuthorization(&'static str),
    Failed(String),
}

pub(crate) enum SystemPackage {
    Deb,
    Rpm,
}

pub(crate) fn system_package() -> Option<SystemPackage> {
    match bundle_type()? {
        BundleType::Deb => Some(SystemPackage::Deb),
        BundleType::Rpm => Some(SystemPackage::Rpm),
        _ => None,
    }
}

pub(crate) async fn install(kind: SystemPackage, bytes: Vec<u8>) -> Outcome {
    match tokio::task::spawn_blocking(move || install_blocking(kind, &bytes)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => Outcome::Failed(format!("{error:#}")),
        Err(error) => Outcome::Failed(format!("系统包安装任务失败：{error}")),
    }
}

fn install_blocking(kind: SystemPackage, bytes: &[u8]) -> Result<Outcome> {
    let (installer, flag, suffix) = match kind {
        SystemPackage::Deb => ("dpkg", "-i", ".deb"),
        SystemPackage::Rpm => ("rpm", "-U", ".rpm"),
    };
    let installer = system_binary(installer)
        .ok_or_else(|| anyhow!("未找到 {installer}，无法安装系统包更新；请手动安装下载的安装包"))?;
    let pkexec = system_binary("pkexec")
        .context("未找到 pkexec（polkit），无法请求系统授权安装更新；请手动安装下载的安装包")?;
    let mut package = tempfile::Builder::new()
        .prefix("meshshare-update-")
        .suffix(suffix)
        .tempfile()
        .context("创建更新包失败")?;
    package.write_all(bytes).context("写入更新包失败")?;
    let output = Command::new(pkexec)
        .arg(installer)
        .arg(flag)
        .arg(package.path())
        .stdin(Stdio::null())
        .output()
        .context("启动系统授权安装失败")?;
    Ok(package_outcome(
        output.status.code(),
        &output.stderr,
        &output.stdout,
    ))
}

fn package_outcome(code: Option<i32>, stderr: &[u8], stdout: &[u8]) -> Outcome {
    match code {
        Some(0) => Outcome::Installed,
        Some(126) => Outcome::NeedsAuthorization("已取消系统授权；更新保留，稍后自动重试"),
        Some(127) => Outcome::NeedsAuthorization("未获得系统授权；请在本机登录桌面后重试"),
        _ => {
            let code = code.map_or_else(|| "被信号终止".to_string(), |code| code.to_string());
            Outcome::Failed(format!(
                "系统包安装失败（退出码 {code}）：{}",
                summarize_output(stderr, stdout)
            ))
        }
    }
}

fn system_binary(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/bin"]
        .into_iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| path.is_file())
}

fn summarize_output(stderr: &[u8], stdout: &[u8]) -> String {
    for bytes in [stderr, stdout] {
        let text = String::from_utf8_lossy(bytes);
        let mut lines: Vec<_> = text
            .lines()
            .rev()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(3)
            .collect();
        if !lines.is_empty() {
            lines.reverse();
            let text = lines.join(" / ");
            let mut chars = text.chars();
            let mut summary: String = chars.by_ref().take(300).collect();
            if chars.next().is_some() {
                summary.push('…');
            }
            return summary;
        }
    }
    "安装程序没有返回错误信息".into()
}

#[cfg(test)]
mod tests {
    use super::{package_outcome, Outcome};

    #[test]
    fn polkit_exit_codes_distinguish_authorization_and_install_failure() {
        for code in [126, 127] {
            assert!(matches!(
                package_outcome(Some(code), b"", b""),
                Outcome::NeedsAuthorization(_)
            ));
        }
        assert!(matches!(
            package_outcome(Some(1), b"dpkg: invalid package", b""),
            Outcome::Failed(message) if message.contains("dpkg: invalid package")
        ));
    }
}
