use crate::autostart::{home_directory, APP_NAME};
use anyhow::Result;
use std::path::PathBuf;

fn config_directory() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(path);
    }
    Ok(home_directory()?.join(".config"))
}

pub(crate) fn paths() -> Result<(PathBuf, PathBuf)> {
    let config = config_directory()?;
    Ok((
        config.join("autostart").join(format!("{APP_NAME}.desktop")),
        config.join(APP_NAME).join("autostart.sh"),
    ))
}

fn desktop_exec_argument(path: &str) -> String {
    let mut escaped = String::from("\"");
    for character in path.chars() {
        if matches!(character, '\\' | '"' | '`' | '$') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped.push('"');
    escaped
}

pub(crate) fn entry_contents(script: &str) -> String {
    let script = desktop_exec_argument(script);
    format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName={APP_NAME}\nComment={APP_NAME} startup\nExec=/bin/sh {script}\nStartupNotify=false\nTerminal=false\n",
    )
}

#[cfg(test)]
mod tests {
    use super::desktop_exec_argument;

    #[test]
    fn desktop_exec_quotes_spaces_and_shell_characters() {
        assert_eq!(
            desktop_exec_argument("/Applications/Mesh Share/$app"),
            "\"/Applications/Mesh Share/\\$app\""
        );
    }
}
