//! Lightweight single-instance coordination for Windows and Linux so opening a
//! second file reuses the active window instead of racing on recovery checkpoints.
#![cfg(not(target_os = "macos"))]

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const LOCK_FILE: &str = "instance.json";

/// Forward any startup files to an already-running primary instance and return
/// `true` if a live primary accepted them (meaning this process should exit).
pub fn forward_to_existing(recovery_dir: &Path, files: &[String]) -> bool {
    let lock_path = recovery_dir.join(LOCK_FILE);
    let Ok(text) = fs::read_to_string(&lock_path) else {
        return false;
    };
    let Ok(info): Result<Value, _> = serde_json::from_str(&text) else {
        return false;
    };
    let Some(port) = info["port"].as_u64().and_then(|p| u16::try_from(p).ok()) else {
        return false;
    };
    let Some(token) = info["token"].as_str() else {
        return false;
    };
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let payload = json!({"token": token, "files": files}).to_string();
    if writeln!(stream, "{payload}").is_err() || stream.flush().is_err() {
        return false;
    }
    let mut ack = String::new();
    BufReader::new(stream)
        .read_line(&mut ack)
        .is_ok_and(|n| n > 0 && ack.trim() == "ok")
}

/// Bind a loopback listener for this primary instance and invoke `on_files`
/// whenever a secondary launch forwards file paths.
pub fn start_listener(
    recovery_dir: &Path,
    on_files: impl Fn(Vec<String>) + Send + 'static,
) -> Option<PathBuf> {
    fs::create_dir_all(recovery_dir).ok()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let token = format!("{}-{nanos}", std::process::id());
    let lock_path = recovery_dir.join(LOCK_FILE);
    let tmp_path = recovery_dir.join(format!("{LOCK_FILE}.{}.tmp", std::process::id()));
    let content = json!({"port": port, "token": token, "pid": std::process::id()}).to_string();
    write_private(&tmp_path, content.as_bytes()).ok()?;
    if fs::rename(&tmp_path, &lock_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        write_private(&lock_path, content.as_bytes()).ok()?;
    }

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok()
                && let Ok(msg) = serde_json::from_str::<Value>(&line)
                && msg["token"].as_str() == Some(token.as_str())
            {
                let files: Vec<String> = msg["files"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut writer = &stream;
                let _ = writeln!(writer, "ok");
                let _ = writer.flush();
                on_files(files);
            }
        }
    });
    Some(lock_path)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
}
