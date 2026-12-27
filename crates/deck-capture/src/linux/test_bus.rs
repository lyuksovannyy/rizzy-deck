//! A message bus of its own for the tests, which nobody but them can reach.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Without any services to start: the usual configuration would bring up the real portal.
const CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:path=SOCKET</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

/// Ends with this.
pub(super) struct Daemon {
    child: Child,
    pub address: String,
}

impl Daemon {
    /// Starts a bus with its socket in this folder.
    pub fn start(folder: &Path) -> Self {
        let (config, socket) = (folder.join("bus.conf"), folder.join("bus"));
        let _ = std::fs::remove_file(&socket);
        let text = CONFIG.replace("SOCKET", &socket.display().to_string());
        std::fs::write(&config, text).unwrap();
        let mut child = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Printed when it listens.
        let output = child.stdout.take().unwrap();
        let mut line = String::new();
        BufReader::new(output).read_line(&mut line).unwrap();
        Self {
            child,
            address: format!("unix:path={}", socket.display()),
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
