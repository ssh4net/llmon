//! Per-harness log formats and data sources. Each harness module turns its
//! CLI's local files into the shared usage and history types.

pub(crate) mod antigravity;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod grok;

use std::io::Write as _;
use std::process::{Command, Stdio};

/// Runs the wrapped status-line command with the same stdin and returns its
/// stdout, or `None` when it cannot run or fails.
pub(crate) fn run_wrapped(command: &str, input: &[u8]) -> Option<String> {
    #[cfg(windows)]
    let mut child = Command::new("cmd");
    #[cfg(windows)]
    child.args(["/C", command]);
    #[cfg(not(windows))]
    let mut child = Command::new("sh");
    #[cfg(not(windows))]
    child.args(["-c", command]);

    let mut child = child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}
