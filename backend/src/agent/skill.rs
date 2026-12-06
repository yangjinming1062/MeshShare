use anyhow::{ensure, Context, Result};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const BUNDLED_SKILL: &str = "agent-skills/meshshare";
const SKILL_FILE: &str = "SKILL.md";
const DISCOVERY_SKILL: &str = ".agents/skills/meshshare";

#[cfg(feature = "gui")]
pub(crate) fn register_desktop(resources: &Path) {
    let source = resources.join(BUNDLED_SKILL);
    if source.join(SKILL_FILE).is_file() {
        register_current_user(&source);
    }
}

pub(super) fn packaged_skill() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let binary_dir = executable.parent().context("找不到 MeshShare 安装目录")?;
    #[cfg(windows)]
    let source = binary_dir.join(BUNDLED_SKILL);
    #[cfg(target_os = "macos")]
    let source = binary_dir.join("../Resources").join(BUNDLED_SKILL);
    #[cfg(target_os = "linux")]
    let source = {
        let sibling = binary_dir.join(BUNDLED_SKILL);
        if sibling.join(SKILL_FILE).is_file() {
            sibling
        } else {
            binary_dir.join("../lib/MeshShare").join(BUNDLED_SKILL)
        }
    };
    ensure!(
        source.join(SKILL_FILE).is_file(),
        "找不到 MeshShare 安装包附带的 Skill"
    );
    Ok(source.canonicalize()?)
}

pub(super) fn register_current_user(source: &Path) -> Option<PathBuf> {
    update_current_user(source, true)
}

fn update_current_user(source: &Path, register: bool) -> Option<PathBuf> {
    let profile = dirs::home_dir()?;
    match change_user_link(&profile, source, register) {
        Ok(path) => path,
        Err(error) => {
            eprintln!(
                "更新 {} 失败：{error:#}",
                profile.join(DISCOVERY_SKILL).display()
            );
            None
        }
    }
}

pub fn handle_installer_command(arguments: &[OsString]) -> Result<bool> {
    let [command] = arguments else {
        return Ok(false);
    };
    match command.to_str() {
        Some("--meshshare-register-agent-skill") => {
            register_current_user(&packaged_skill()?);
        }
        Some("--meshshare-unregister-agent-skill") => {
            if let Ok(source) = packaged_skill() {
                update_current_user(&source, false);
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right || left.canonicalize().is_ok_and(|resolved| resolved == right)
}

fn change_user_link(profile: &Path, source: &Path, register: bool) -> Result<Option<PathBuf>> {
    let source = source.canonicalize()?;
    let link = profile.join(DISCOVERY_SKILL);
    let parent = link.parent().context("Skill 路径缺少上级目录")?;
    match fs::read_link(&link) {
        Ok(stored) => {
            let current = if stored.is_absolute() {
                stored
            } else {
                parent.join(stored)
            };
            let same_bundle = same_path(&current, &source);
            if register && same_bundle {
                return Ok(Some(link.join(SKILL_FILE)));
            }
            let obsolete =
                register && current.ends_with(BUNDLED_SKILL) && !current.join(SKILL_FILE).exists();
            if !same_bundle && !obsolete {
                return Ok(None);
            }
            remove_link(&link)?;
        }
        Err(_) if fs::symlink_metadata(&link).is_ok() => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if register {
        fs::create_dir_all(parent)?;
        create_link(&source, &link)?;
        return Ok(Some(link.join(SKILL_FILE)));
    }
    Ok(None)
}

#[cfg(unix)]
fn create_link(target: &Path, link: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(target, link)?)
}

#[cfg(unix)]
fn remove_link(path: &Path) -> Result<()> {
    Ok(fs::remove_file(path)?)
}

#[cfg(windows)]
fn create_link(target: &Path, link: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let powershell =
        PathBuf::from(std::env::var_os("SystemRoot").context("找不到 Windows 系统目录")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    // 文件名和路径作为数据传入。Junction 可由普通安装用户创建。
    let output = std::process::Command::new(powershell)
        .creation_flags(CREATE_NO_WINDOW)
        .env("MESHSHARE_AGENT_SKILL_SOURCE", crate::fsutil::display_absolute_path(target))
        .env("MESHSHARE_AGENT_SKILL_LINK", link)
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$target = [System.Management.Automation.WildcardPattern]::Escape($env:MESHSHARE_AGENT_SKILL_SOURCE); New-Item -ItemType Junction -Path $env:MESHSHARE_AGENT_SKILL_LINK -Target $target -ErrorAction Stop | Out-Null"])
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(windows)]
fn remove_link(path: &Path) -> Result<()> {
    Ok(fs::remove_dir(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packaged_at(base: &Path) -> PathBuf {
        let source = base.join(BUNDLED_SKILL);
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join(SKILL_FILE), b"bundled").unwrap();
        source
    }

    #[test]
    fn discovery_link_follows_package_updates_and_uninstall() {
        let scratch = tempfile::tempdir().unwrap();
        let source = packaged_at(&scratch.path().join("installation [with spaces]"));
        let profile = scratch.path().join("agent [profile]");
        let registered = change_user_link(&profile, &source, true).unwrap().unwrap();
        assert_eq!(registered, profile.join(DISCOVERY_SKILL).join(SKILL_FILE));
        assert_eq!(
            change_user_link(&profile, &source, true).unwrap().as_ref(),
            Some(&registered)
        );
        fs::write(source.join(SKILL_FILE), b"upgraded").unwrap();
        assert_eq!(fs::read(&registered).unwrap(), b"upgraded");
        change_user_link(&profile, &source, false).unwrap();
        assert!(fs::symlink_metadata(registered.parent().unwrap()).is_err());
        assert_eq!(fs::read(source.join(SKILL_FILE)).unwrap(), b"upgraded");
    }

    #[test]
    fn installation_preserves_a_personal_skill_in_the_discovery_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let source = packaged_at(&scratch.path().join("installation"));
        let profile = scratch.path().join("user");
        let personal = profile.join(DISCOVERY_SKILL);
        fs::create_dir_all(&personal).unwrap();
        fs::write(personal.join(SKILL_FILE), b"personal").unwrap();
        assert!(change_user_link(&profile, &source, true).unwrap().is_none());
        change_user_link(&profile, &source, false).unwrap();
        assert_eq!(fs::read(personal.join(SKILL_FILE)).unwrap(), b"personal");
    }

    #[test]
    fn relocating_a_bundle_refreshes_its_stale_links() {
        let scratch = tempfile::tempdir().unwrap();
        let source = packaged_at(&scratch.path().join("old"));
        let profile = scratch.path().join("agent profile");
        assert!(change_user_link(&profile, &source, true).unwrap().is_some());
        fs::remove_file(source.join(SKILL_FILE)).unwrap();
        fs::remove_dir(source).unwrap();
        let replacement = packaged_at(&scratch.path().join("new"));
        assert!(change_user_link(&profile, &replacement, true)
            .unwrap()
            .is_some());
        assert_eq!(
            fs::read(profile.join(DISCOVERY_SKILL).join(SKILL_FILE)).unwrap(),
            b"bundled"
        );
    }
}
