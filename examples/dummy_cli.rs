use std::{
    io::{self, BufRead, Write},
    process,
    thread,
    time::Duration,
};

/// Program CLI dummy lintas-platform untuk pengujian otomatis PTY, batcher,
/// WebSocket, reconnect/replay, dan penutupan sesi tanpa bergantung pada `agy`.
fn main() {
    let mut stdout = io::stdout();
    let _ = writeln!(stdout, "READY");
    let _ = writeln!(stdout, "\x1b[32mANSI_BOOT_OK\x1b[0m");
    let _ = stdout.flush();

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let cmd = raw.trim();
        if cmd.is_empty() {
            continue;
        }
        if let Some(rest) = cmd.strip_prefix("BURST ") {
            let count: usize = rest.trim().parse().unwrap_or(10);
            for i in 0..count {
                let _ = writeln!(stdout, "LINE_{i}");
            }
            let _ = stdout.flush();
        } else if let Some(rest) = cmd.strip_prefix("SLEEP ") {
            let ms: u64 = rest.trim().parse().unwrap_or(100);
            thread::sleep(Duration::from_millis(ms));
            let _ = writeln!(stdout, "WOKE");
            let _ = stdout.flush();
        } else if let Some(rest) = cmd.strip_prefix("EXIT ") {
            let code: i32 = rest.trim().parse().unwrap_or(0);
            let _ = writeln!(stdout, "BYE");
            let _ = stdout.flush();
            process::exit(code);
        } else {
            let _ = writeln!(stdout, "ECHO:{cmd}");
            let _ = stdout.flush();
        }
    }
}
