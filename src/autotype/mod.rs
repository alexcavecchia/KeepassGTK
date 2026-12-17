//! Auto-type support.
//!
//! The credentials are typed into whichever window had the focus before
//! KeepassGTK was activated. Typing is delegated to the external `xdotool`
//! utility so the sequence behaves like real keyboard input.

use std::process::Command;

/// Types the given sequence into the currently focused window using xdotool.
pub fn type_sequence(sequence: &str) -> Result<(), String> {
    let status = Command::new("xdotool")
        .args(["type", "--clearmodifiers", "--delay", "30", sequence])
        .status()
        .map_err(|e| format!("xdotool not available: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("xdotool failed".into())
    }
}

/// Types `username`, a tab and `password` into the focused window.
pub fn auto_type(username: &str, password: &str) -> Result<(), String> {
    type_sequence(&format!("{}\t{}", username, password))
}
