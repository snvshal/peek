use std::io::{self, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

const MAX_STDERR_BYTES: usize = 8 * 1024;

pub(crate) struct CappedOutput {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) status: ExitStatus,
    pub(crate) truncated: bool,
    pub(crate) cancelled: bool,
}

/// Run a child process while capping captured stdout and allowing cooperative cancellation.
/// Stdout is read on a helper thread so cancellation checks never block on a silent child.
pub(crate) fn run_command_capped(
    cmd: &mut Command,
    max_stdout_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> io::Result<CappedOutput> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let remaining = MAX_STDERR_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            captured.extend_from_slice(&buf[..n.min(remaining)]);
                        }
                    }
                }
            }
            captured
        })
    });

    let (stdout_handle, stdout_rx) = match child.stdout.take() {
        Some(mut stdout) => {
            let (stdout_tx, stdout_rx) = mpsc::sync_channel::<Vec<u8>>(4);
            let handle = std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            if stdout_tx.send(chunk[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            });
            (Some(handle), Some(stdout_rx))
        }
        None => (None, None),
    };

    let mut stdout_buf = Vec::new();
    let mut truncated = false;
    let mut cancelled = false;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        let recv = match (&stdout_rx, cancel.is_some()) {
            (Some(rx), true) => rx.recv_timeout(Duration::from_millis(25)),
            (Some(rx), false) => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            (None, _) => break,
        };
        match recv {
            Ok(data) => {
                if stdout_buf.len() + data.len() > max_stdout_bytes {
                    let keep = max_stdout_bytes.saturating_sub(stdout_buf.len());
                    stdout_buf.extend_from_slice(&data[..keep]);
                    truncated = true;
                    let _ = child.kill();
                    break;
                }
                stdout_buf.extend_from_slice(&data);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdout_rx);

    let status = child.wait()?;
    let stderr = if cancelled || truncated {
        // Don't block if a grandchild process inherited the stdout/stderr pipes.
        Vec::new()
    } else {
        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    };

    Ok(CappedOutput {
        stdout: stdout_buf,
        stderr,
        status,
        truncated,
        cancelled,
    })
}

pub(crate) fn bytes_to_utf8_capped(bytes: &[u8], truncated: bool) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(e) if truncated && e.error_len().is_none() => {
            // Cut fell mid-UTF-8 sequence; drop trailing partial bytes cleanly.
            String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()
        }
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

pub(crate) fn drop_partial_last_line(bytes: &[u8], truncated: bool) -> &[u8] {
    if !truncated || bytes.ends_with(b"\n") {
        return bytes;
    }
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(pos) => &bytes[..=pos],
        None => &[],
    }
}

pub(crate) fn first_stderr_line(stderr: &[u8], fallback: &str) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    line.map(|s| s.to_string())
        .unwrap_or_else(|| fallback.to_string())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::run_command_capped;
    use super::{bytes_to_utf8_capped, drop_partial_last_line};
    use crate::viewer::MAX_VIEW_SIZE;
    #[cfg(unix)]
    use std::process::Command;

    #[test]
    fn bytes_to_utf8_capped_handles_utf8_boundary() {
        assert_eq!(bytes_to_utf8_capped(b"hello", false), "hello");

        // Place a 2-byte UTF-8 char cut after its leading byte.
        let mut bytes = vec![b'a'; MAX_VIEW_SIZE - 1];
        bytes.push("é".as_bytes()[0]);
        let text = bytes_to_utf8_capped(&bytes, true);
        assert_eq!(text.len(), MAX_VIEW_SIZE - 1);
        assert!(text.bytes().all(|b| b == b'a'));
    }

    #[test]
    fn drop_partial_last_line_keeps_only_complete_lines_when_truncated() {
        assert_eq!(
            drop_partial_last_line(b"a.rs\nb.rs\npart", true),
            b"a.rs\nb.rs\n"
        );
        assert_eq!(
            drop_partial_last_line(b"a.rs\nb.rs\n", true),
            b"a.rs\nb.rs\n"
        );
        assert_eq!(drop_partial_last_line(b"partial", false), b"partial");
        assert_eq!(drop_partial_last_line(b"partial", true), b"");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_capped_stops_at_limit_and_allows_exact_size() {
        let mut exact = Command::new("sh");
        exact.args(["-c", "printf '12345'"]);
        let out = run_command_capped(&mut exact, 5, None).unwrap();
        assert!(!out.truncated);
        assert!(!out.cancelled);
        assert_eq!(out.stdout, b"12345");

        let mut over = Command::new("sh");
        over.args(["-c", "head -c 65536 /dev/zero"]);
        let out = run_command_capped(&mut over, 1024, None).unwrap();
        assert!(out.truncated);
        assert!(!out.cancelled);
        assert_eq!(out.stdout.len(), 1024);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_capped_cancels_silent_blocked_child() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            cancel_trigger.store(true, Ordering::Relaxed);
        });

        let start = Instant::now();
        let mut silent = Command::new("sh");
        silent.args(["-c", "exec sleep 10"]);
        let out = run_command_capped(&mut silent, 1024, Some(&cancel)).unwrap();
        assert!(out.cancelled);
        assert!(!out.truncated);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "cancel took too long: {:?}",
            start.elapsed()
        );
    }
}
