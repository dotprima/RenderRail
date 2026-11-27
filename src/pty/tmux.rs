#[cfg(all(unix, feature = "tmux"))]
use std::{path::Path, process::Command};

#[cfg(all(unix, feature = "tmux"))]
use portable_pty::CommandBuilder;

/// Menghasilkan nama sesi tmux deterministik yang aman (`renderrail-<id>`).
pub fn deterministic_tmux_name(session_id: &str) -> String {
    let clean: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    format!("renderrail-{clean}")
}

#[cfg(all(unix, feature = "tmux"))]
pub fn is_tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(not(all(unix, feature = "tmux")))]
pub fn is_tmux_available() -> bool {
    false
}

#[cfg(all(unix, feature = "tmux"))]
pub fn has_session(tmux_name: &str) -> bool {
    Command::new("tmux")
        .args(["has-session", "-t", tmux_name])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(all(unix, feature = "tmux"))]
pub fn wait_until_session_ready(tmux_name: &str, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if has_session(tmux_name) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    has_session(tmux_name)
}

#[cfg(not(all(unix, feature = "tmux")))]
pub fn has_session(_tmux_name: &str) -> bool {
    false
}

#[cfg(all(unix, feature = "tmux"))]
pub fn kill_session(tmux_name: &str) {
    let _ = Command::new("tmux")
        .args(["kill-session", "-t", tmux_name])
        .output();
}

#[cfg(not(all(unix, feature = "tmux")))]
pub fn kill_session(_tmux_name: &str) {}

/// Membangun perintah `tmux new-session -A -s <name> ... -- <binary> <args...>`
/// tanpa shell sehingga input tidak pernah dieksekusi lewat sh.
#[cfg(all(unix, feature = "tmux"))]
pub fn build_new_session_command(
    tmux_name: &str,
    binary: &str,
    args: &[String],
    working_dir: &Path,
) -> CommandBuilder {
    let mut cmd = CommandBuilder::new("tmux");
    cmd.args(["new-session", "-A", "-s", tmux_name]);
    if working_dir.exists() {
        cmd.arg("-c");
        cmd.arg(working_dir.to_string_lossy().as_ref());
    }
    cmd.arg("--");
    cmd.arg(binary);
    cmd.args(args);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd
}

#[cfg(all(unix, feature = "tmux"))]
pub fn build_attach_command(tmux_name: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new("tmux");
    cmd.args(["attach-session", "-t", tmux_name]);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_safe_deterministic_tmux_name() {
        assert_eq!(
            deterministic_tmux_name("abc-123:def.456"),
            "renderrail-abc-123_def_456"
        );
    }

    #[cfg(all(unix, feature = "tmux"))]
    #[test]
    fn real_tmux_spawn_detach_reattach_and_kill() {
        use std::{
            io::{Read, Write},
            sync::{Arc, Mutex},
            time::{Duration, Instant},
        };

        use portable_pty::{native_pty_system, PtySize};

        if !is_tmux_available() {
            eprintln!("tmux tidak tersedia, melewati test real tmux");
            return;
        }

        let name = format!("renderrail-test-{}", uuid::Uuid::new_v4().simple());
        let pty_sys = native_pty_system();

        // 1. Spawn proses interaktif (/bin/cat) di dalam sesi tmux melalui PTY.
        let pair1 = pty_sys
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty 1");
        let cmd1 = build_new_session_command(&name, "/bin/cat", &[], Path::new("/tmp"));
        let mut child1 = pair1.slave.spawn_command(cmd1).expect("spawn tmux 1");
        drop(pair1.slave);

        let mut reader1 = pair1.master.try_clone_reader().expect("reader 1");
        let mut writer1 = pair1.master.take_writer().expect("writer 1");
        let out1 = Arc::new(Mutex::new(Vec::<u8>::new()));
        let out1_bg = out1.clone();
        let t1 = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = reader1.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out1_bg.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });

        std::thread::sleep(Duration::from_millis(300));
        assert!(has_session(&name), "sesi tmux harus hidup setelah spawn");

        writer1
            .write_all(b"MARKER_BEFORE_RESTART\n")
            .and_then(|_| writer1.flush())
            .expect("write before detach");

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if String::from_utf8_lossy(&out1.lock().unwrap()).contains("MARKER_BEFORE_RESTART") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            String::from_utf8_lossy(&out1.lock().unwrap()).contains("MARKER_BEFORE_RESTART"),
            "output sebelum restart harus terlihat"
        );

        // 2. Simulasi server restart: lepas/hentikan klien tmux SAJA (bukan tmux kill-session).
        let _ = child1.kill();
        let _ = child1.wait();
        drop(writer1);
        drop(pair1.master);
        let _ = t1.join();
        std::thread::sleep(Duration::from_millis(200));

        assert!(
            has_session(&name),
            "sesi tmux harus tetap hidup setelah server detach/restart"
        );

        // 3. Reattach dari PTY baru -> layar lama harus muncul kembali & input baru berfungsi.
        let pair2 = pty_sys
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty 2");
        let cmd2 = build_attach_command(&name);
        let mut child2 = pair2.slave.spawn_command(cmd2).expect("attach tmux 2");
        drop(pair2.slave);

        let mut reader2 = pair2.master.try_clone_reader().expect("reader 2");
        let mut writer2 = pair2.master.take_writer().expect("writer 2");
        let out2 = Arc::new(Mutex::new(Vec::<u8>::new()));
        let out2_bg = out2.clone();
        let t2 = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = reader2.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out2_bg.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });

        let deadline2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline2 {
            if String::from_utf8_lossy(&out2.lock().unwrap()).contains("MARKER_BEFORE_RESTART") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            String::from_utf8_lossy(&out2.lock().unwrap()).contains("MARKER_BEFORE_RESTART"),
            "layar terakhir harus kembali saat reattach ke sesi tmux"
        );

        writer2
            .write_all(b"MARKER_AFTER_REATTACH\n")
            .and_then(|_| writer2.flush())
            .expect("write after reattach");

        let deadline3 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline3 {
            if String::from_utf8_lossy(&out2.lock().unwrap()).contains("MARKER_AFTER_REATTACH") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            String::from_utf8_lossy(&out2.lock().unwrap()).contains("MARKER_AFTER_REATTACH"),
            "sesi hasil reattach harus tetap menerima input baru"
        );

        // 4. Tutup eksplisit -> sesi tmux benar-benar dihentikan.
        kill_session(&name);
        let _ = child2.kill();
        let _ = child2.wait();
        drop(writer2);
        drop(pair2.master);
        let _ = t2.join();
        assert!(!has_session(&name), "kill_session harus menghentikan sesi tmux");
    }

    #[cfg(all(unix, feature = "tmux"))]
    #[test]
    fn real_tmux_sets_working_directory_with_dash_c() {
        use std::{
            fs,
            io::Read,
            time::{Duration, Instant},
        };

        use portable_pty::{native_pty_system, PtySize};

        if !is_tmux_available() {
            return;
        }

        let target_dir = std::env::temp_dir().join(format!(
            "renderrail-tmux-cwd-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&target_dir).unwrap();
        let canon = fs::canonicalize(&target_dir).unwrap();

        let name = format!("renderrail-cwd-{}", uuid::Uuid::new_v4().simple());
        let pty_sys = native_pty_system();
        let pair = pty_sys
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");

        // Jalankan `pwd` lewat tmux -c <project_dir> dan verifikasi outputnya sama dengan target_dir.
        let cmd = build_new_session_command(
            &name,
            "/bin/sh",
            &["-c".to_string(), "pwd; sleep 1".to_string()],
            &canon,
        );
        let mut child = pair.slave.spawn_command(cmd).expect("spawn tmux cwd");
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("reader");
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        let expected = canon.to_string_lossy().into_owned();
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            if let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                collected.extend_from_slice(&buf[..n]);
                if String::from_utf8_lossy(&collected).contains(&expected) {
                    break;
                }
            } else {
                break;
            }
        }

        kill_session(&name);
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&target_dir);

        let text = String::from_utf8_lossy(&collected);
        assert!(
            text.contains(&expected),
            "tmux -c harus menjalankan proses di cwd {expected}, output: {text:?}"
        );
    }
}
