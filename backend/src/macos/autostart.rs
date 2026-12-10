use crate::autostart::home_directory;
use anyhow::Result;
use std::path::PathBuf;

const BUNDLE_IDENTIFIER: &str = "com.meshshare.desktop";

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn paths() -> Result<(PathBuf, PathBuf)> {
    let library = home_directory()?.join("Library");
    Ok((
        library
            .join("LaunchAgents")
            .join(format!("{BUNDLE_IDENTIFIER}.plist")),
        library
            .join("Application Support")
            .join("MeshShare")
            .join("autostart.sh"),
    ))
}

pub(crate) fn entry_contents(script: &str) -> String {
    let script = xml_escape(script);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>{BUNDLE_IDENTIFIER}</string><key>AssociatedBundleIdentifiers</key><array><string>{BUNDLE_IDENTIFIER}</string></array><key>ProgramArguments</key><array><string>/bin/sh</string><string>{script}</string></array><key>RunAtLoad</key><true/><key>LimitLoadToSessionType</key><string>Aqua</string></dict></plist>\n",
    )
}

#[cfg(test)]
mod tests {
    use super::xml_escape;

    #[test]
    fn plist_values_are_xml_escaped() {
        assert_eq!(xml_escape("a<&\"'"), "a&lt;&amp;&quot;&apos;");
    }
}
