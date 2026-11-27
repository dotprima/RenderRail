use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::Path,
    process,
    thread,
    time::Duration,
};

/// Program CLI dummy lintas-platform untuk pengujian otomatis:
/// 1. Mode interaktif PTY (tanpa `-p`): cetak READY + ANSI, echo stdin, BURST, SLEEP, EXIT.
/// 2. Mode headless job (`-p <prompt>`): cetak event NDJSON `stream-json` dan dukung
///    perintah simulasi MAKE_FILE, FAIL_ONCE, ALWAYS_FAIL, SLEEP_JOB.
fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(prompt) = extract_prompt_arg(&args) {
        run_headless_job(&prompt);
        return;
    }

    run_interactive();
}

fn extract_prompt_arg(args: &[String]) -> Option<String> {
    let mut i = 1;
    while i < args.len() {
        if (args[i] == "-p" || args[i] == "--prompt" || args[i] == "--print") && i + 1 < args.len()
        {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn run_headless_job(prompt: &str) {
    let mut stdout = io::stdout();
    let _ = writeln!(stdout, r#"{{"type":"system","event":"started"}}"#);
    let _ = stdout.flush();

    if let Some(rest) = prompt.strip_prefix("SLEEP_JOB:") {
        let ms: u64 = rest.trim().parse().unwrap_or(500);
        let _ = writeln!(stdout, r#"{{"type":"assistant","text":"sleeping {ms}ms"}}"#);
        let _ = stdout.flush();
        thread::sleep(Duration::from_millis(ms));
        let _ = writeln!(stdout, r#"{{"type":"result","status":"ok"}}"#);
        let _ = stdout.flush();
        process::exit(0);
    }

    if let Some(marker) = prompt.strip_prefix("FAIL_ONCE:") {
        let path = Path::new(marker.trim());
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, b"attempted");
            let _ = writeln!(stdout, r#"{{"type":"error","message":"simulated transient failure"}}"#);
            let _ = stdout.flush();
            process::exit(1);
        }
        let _ = writeln!(stdout, r#"{{"type":"result","status":"ok","recovered":true}}"#);
        let _ = stdout.flush();
        process::exit(0);
    }

    if prompt.starts_with("ALWAYS_FAIL") {
        let _ = writeln!(stdout, r#"{{"type":"error","message":"simulated permanent failure"}}"#);
        let _ = stdout.flush();
        process::exit(2);
    }

    if let Some(target) = prompt.strip_prefix("MAKE_FILE:") {
        let path = Path::new(target.trim());
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let content = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZdummy-video-bytes";
        if let Err(err) = fs::write(path, content) {
            let _ = writeln!(stdout, r#"{{"type":"error","message":"write failed: {err}"}}"#);
            let _ = stdout.flush();
            process::exit(1);
        }
        let escaped = target.trim().replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(
            stdout,
            r#"{{"type":"result","status":"ok","output_path":"{escaped}"}}"#
        );
        let _ = stdout.flush();
        process::exit(0);
    }

    let escaped = prompt.replace('\\', "\\\\").replace('"', "\\\"");
    let _ = writeln!(stdout, r#"{{"type":"assistant","text":"processed: {escaped}"}}"#);
    let _ = writeln!(stdout, r#"{{"type":"result","status":"ok"}}"#);
    let _ = stdout.flush();
    process::exit(0);
}

fn run_interactive() {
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
