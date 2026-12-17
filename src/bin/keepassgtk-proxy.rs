//! Native messaging host for the KeepassGTK browser extension.
//!
//! Firefox and Chromium start this binary and exchange length-prefixed JSON
//! messages over stdin/stdout. Every request is forwarded to the running
//! application through the Unix socket in `$XDG_RUNTIME_DIR/keepassgtk`, which
//! keeps the database and the unlock state inside the GUI process. If no
//! instance is running the proxy reports an error to the browser.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

/// Candidate browser-protocol socket paths, newest location first.
fn socket_candidates() -> Vec<String> {
    let dir = match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) => std::path::PathBuf::from(dir),
        Err(_) => std::path::PathBuf::from("/tmp"),
    };
    vec![dir
        .join("keepassgtk")
        .join("browser.sock")
        .to_string_lossy()
        .into_owned()]
}

fn read_message(stdin: &mut impl Read) -> Option<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stdin.read_exact(&mut len_buf).ok()?;
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    stdin.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_message(stdout: &mut impl Write, msg: &[u8]) {
    let len = msg.len() as u32;
    let _ = stdout.write_all(&len.to_le_bytes());
    let _ = stdout.write_all(msg);
    let _ = stdout.flush();
}

fn main() {
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    loop {
        let Some(msg) = read_message(&mut stdin) else { break; };
        let text = String::from_utf8_lossy(&msg);
        // forward to socket (try the current location, then the legacy one)
        let mut stream = match socket_candidates()
            .into_iter()
            .find_map(|path| UnixStream::connect(path).ok())
        {
            Some(s) => s,
            None => {
                let resp = b"{\"error\":\"app not running\"}";
                write_message(&mut stdout, resp);
                continue;
            }
        };
        let mut req = text.to_string();
        req.push('\n');
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        // read response line
        let mut reader = std::io::BufReader::new(&stream);
        let mut resp = String::new();
        use std::io::BufRead;
        if reader.read_line(&mut resp).is_ok() {
            write_message(&mut stdout, resp.trim().as_bytes());
        } else {
            let r = b"{\"error\":\"no response\"}";
            write_message(&mut stdout, r);
        }
    }
}
