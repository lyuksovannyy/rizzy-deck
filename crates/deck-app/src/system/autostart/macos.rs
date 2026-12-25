//! A launch agent. Not run on this OS yet.

use super::{ID, remove, write_if_changed};
use std::io;
use std::path::{Path, PathBuf};

pub fn enable(executable: &Path) -> io::Result<()> {
    let program = escape(&executable.to_string_lossy());
    write_if_changed(
        &file()?,
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{ID}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{program}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>AssociatedBundleIdentifiers</key>
    <string>{ID}</string>
</dict>
</plist>
"#
        ),
    )
}

pub fn disable() -> io::Result<()> {
    remove(&file()?)
}

fn file() -> io::Result<PathBuf> {
    std::env::home_dir()
        .map(|home| home.join(format!("Library/LaunchAgents/{ID}.plist")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no home directory"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
