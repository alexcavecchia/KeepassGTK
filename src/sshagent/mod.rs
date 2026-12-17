//! SSH agent integration: adds decrypted private keys from the database to the
//! running `ssh-agent` so command-line tools can use them for the configured
//! lifetime.

use std::process::Command;

/// Adds a private key file to the running `ssh-agent`.
pub fn add_key(path: &str) -> Result<(), String> {
    let status = Command::new("ssh-add")
        .arg(path)
        .status()
        .map_err(|e| format!("ssh-add not available: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("ssh-add failed".into())
    }
}
