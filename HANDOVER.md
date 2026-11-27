# RenderRail — Technical Handover

Dokumen ini merangkum arsitektur, status implementasi, lingkungan pengembangan, aturan keamanan, dan langkah berikutnya agar engineer atau AI berikutnya dapat melanjutkan proyek secara langsung tanpa mengulang investigasi.

---

## 1. Ringkasan Proyek

**RenderRail** adalah aplikasi web self-hosted single-user (1 binary Rust, Leptos 0.8 + Axum 0.8 + MySQL 8 + `portable-pty`) untuk menjalankan dan memantau **Antigravity CLI (`agy`)** dari desktop maupun ponsel:
- Sesi terminal interaktif persisten (`xterm.js` lokal, byte mentah PTY, optional `tmux` di Linux/Unix, fitur Lanjutkan Sesi).
- Antrean job headless (`agy -p <prompt> --output-format stream-json`) dengan worker, retry, cancel, timeout, recovery, dan download HTTP Range.
- Workspace per project (`project-N`) dengan alokasi atomik, path jail ketat, live file explorer (`notify-debouncer-full` + fallback polling), multi-tab read-only viewers (semua JS dibundel lokal, tanpa CDN).
- **Drive** berbasis pin referensi `(project_id, rel_path)` tanpa menyalin file, sinkron rename otomatis (best-effort), status live dari disk, dan auto-pin output job opsional.
- Deteksi & 1-klik installer `agy` lewat PTY read-only (`kind = 'INSTALL'`) dengan override binary dinamis tanpa restart server.

---

## 2. Status Milestone & Riwayat Commit (`main`)

| Commit | Milestone | Status |
|---|---|---|
| `a68b5a7` | v1 M1: Skeleton Leptos+Axum, MySQL migrations, single-user auth (Argon2 + encrypted cookie + rate limiter) | Selesai |
| `f5aaf26` | v1 M2: SessionManager, `portable-pty`, batcher `seq` tunggal, WS replay/resync, UI Sesi | Selesai |
| `e730163` | v1 M2 Fix: `xterm.js` lokal + `addon-fit`, penyimpanan byte mentah `LONGBLOB`, resize & tail replay | Selesai |
| `8bcc396` | v1 M3: Job queue worker, `CompletionDetector`, download HTTP Range (`200`/`206`/`416`), UI Queue | Selesai |
| `477e5d3` | v1 M4: `tmux` reattach (Linux), startup recovery, cek login `agy`, cleanup retensi, graceful shutdown | Selesai |
| `c95e893` | v2 M1: Design tokens, IDE AppShell (sidebar desktop / bottom nav mobile, dark-first + light toggle), komponen reusable | Selesai |
| `7ae460f` | v2 M2: Workspace `project-N`, path jail, `--dangerously-skip-permissions` default config, strict `stream-json` detector, UI Projects | Selesai |
| `9981198` | v2 M3: Isolasi DB uji `renderrail_test`, deteksi & 1-klik installer `agy` PTY + dynamic override tanpa restart | Selesai |
| `23742a5` | v2 M4: Live watcher (`notify-debouncer-full` + polling), endpoint file aman (`nosniff`, `CSP: sandbox`, SVG via `<img>`), semua viewer lokal, split workspace sesi | Selesai |
| `f6d3579` | v2 M5: Drive pin referensi, rename hook transaksional, auto-pin job output, menu konteks klik kanan & long-press | Selesai |
| `1a0e8f8` | v2 Tambahan: Fitur **Lanjutkan Sesi** (`-c` per-`cwd` untuk interaktif, `-r <id>` untuk lanjutkan JOB di sesi baru, migrasi `0004`) | Selesai |
| `f50229b` | **v2 M6 Bagian A**: Verifikasi penuh (54/54 test Windows lulus, release build Windows lulus, uji `agy` asli + audit Chrome UI 375px/1440px dark/light 28/28 lulus) + 8 bug fix | **Selesai (HEAD saat ini)** |
| *(Belum)* | **v2 M6 Bagian B**: Packaging deploy (`deploy/*`) dan `README.md` final | **Tugas berikutnya (menunggu persetujuan user)** |

---

## 3. Struktur Direktori & File Kunci

```text
D:\RenderRail\
├── Cargo.toml                         # Features: ssr, hydrate, tmux; leptos metadata
├── config.toml.example                # Template konfigurasi lengkap (JANGAN commit config.toml/.env)
├── THIRD_PARTY_LICENSES               # Lisensi xterm, CodeMirror 6, marked, DOMPurify, pdfjs-dist, mammoth
├── migrations/
│   ├── 0001_init.sql                  # sessions, session_messages, jobs
│   ├── 0002_raw_pty_bytes.sql         # payload LONGBLOB untuk byte mentah PTY
│   ├── 0003_v2_workspace_drive_settings.sql  # projects, drive_items (utf8mb4_bin), app_settings, FK project_id
│   └── 0004_session_resume.sql        # sessions.agy_conversation_id, resume_count, last_resumed_at
├── public/
│   ├── js/
│   │   ├── theme.js                   # Dark/light toggle + event renderrail-theme-change
│   │   ├── xterm_bridge.js            # Wrapper xterm.js + FitAddon + rAF write batcher + filter report saat replay
│   │   └── viewer_bridge.js           # Bridge CodeMirror 6, Markdown+DOMPurify, pdf.js, mammoth.js, clipboard, splitter
│   └── vendor/                        # SEMUA library JS lokal (ZERO CDN)
│       ├── codemirror/cm6-bundle.js
│       ├── mammoth/mammoth.browser.min.js
│       ├── marked/markdown-bundle.js
│       ├── pdfjs/{pdf.min.mjs, pdf.worker.min.mjs}
│       └── xterm/{xterm.js, addon-fit.js, xterm.css, LICENSE-XTERM}
├── style/main.css                     # Single CSS file (design tokens, IDE shell, split panes, viewers, Drive, responsive)
├── src/
│   ├── lib.rs                         # #![recursion_limit = "256"], exports, wasm hydrate entry
│   ├── main.rs                        # CLI (hash-password), startup recovery, watcher rename hook, Axum router, graceful shutdown
│   ├── config.rs                      # AppConfig + default values (default_args, resume_args, job_args)
│   ├── protocol.rs                    # DTO & WS protocol (SessionDto, JobDto, DriveItemDto, ReplayBuffer, dll.)
│   ├── state.rs                       # AppState (db, auth, agy_health, workspace, watchers, sessions, worker, installer)
│   ├── auth/                          # Argon2id password, signed/encrypted cookie, Origin guard, trusted_proxies rate limiter
│   ├── db/                            # sessions.rs, messages.rs, jobs.rs, projects.rs, drive.rs (Vec<u8> decode), settings.rs
│   ├── workspace/                     # allocator.rs, jail.rs, fs.rs, watcher.rs
│   ├── pty/                           # session.rs, manager.rs, batcher.rs, tmux.rs
│   ├── worker/                        # job_worker.rs, detector.rs, cleanup.rs
│   ├── installer.rs                   # 1-klik agy installer PTY + dynamic binary override
│   ├── agy_check.rs                   # Non-interactive agy login check
│   ├── routes/                        # health.rs, ws.rs, ws_files.rs, files.rs, download.rs
│   ├── server_fns/                    # auth.rs, sessions.rs, jobs.rs, projects.rs, files.rs, drive.rs, system.rs
│   └── app/
│       ├── mod.rs                     # HTML shell (memuat vendor scripts lokal) & Leptos Router (7 route)
│       ├── layout.rs                  # AppLayout wrapper
│       ├── components/                # shell.rs, badges.rs, icons.rs, states.rs, agy_card.rs, file_explorer.rs, file_viewer.rs, workspace_files.rs
│       └── pages/                     # login.rs, sessions.rs, session_detail.rs, queue.rs, projects.rs, drive.rs, settings.rs
├── examples/dummy_cli.rs              # CLI dummy lintas-platform untuk test PTY & headless job
└── tests/
    ├── common/mod.rs                  # Isolasi DB uji `renderrail_test` (menolak DB dev `renderrail`) & tempdir workspace
    ├── m1_integration.rs
    ├── m2_pty_and_ws.rs
    ├── m3_jobs_and_download.rs
    ├── m4_recovery_and_hardening.rs
    ├── v2_m2_workspace.rs
    ├── v2_m3_installer.rs
    ├── v2_m4_files_and_watcher.rs
    ├── v2_m5_drive.rs
    └── v2_session_resume.rs
```

---

## 4. Invarian Arsitektur & Keamanan (WAJIB DIPERTAHANKAN)

1. **Auth & CSRF/Origin**:
   - Semua route API, server functions (kecuali `login`/`check_auth`), dan WebSocket (`/ws/sessions/:id`, `/ws/projects/:id/files`) wajib memeriksa cookie sesi terenkripsi (`state.auth.require_authenticated`).
   - Semua WS dan POST sensitif wajib validasi header `Origin` terhadap `server.allowed_origins` eksplisit (tidak pernah disimpulkan dari `Host`).
   - Rate limiter login hanya membaca `X-Forwarded-For` bila peer address termasuk `server.trusted_proxies`.
2. **Path Jail & Serving File**:
   - Semua operasi file (explorer, preview teks, endpoint raw file, Drive pin, auto-pin job) wajib lewat `src/workspace/jail.rs` (`validate_relative_path`, `resolve_existing_in_root`, `rel_path_within_root`): tolak `..`, `.`, path absolut, drive/UNC Windows, reserved names Windows (`CON`, `NUL`, dll.), symlink escape keluar root project, dan panjang > 700 karakter.
   - Tidak ada endpoint file terpisah untuk Drive; semua konten dibaca lewat `GET /api/projects/{id}/files/{*path}` (`?download=1` mengirim `Content-Disposition: attachment`).
   - Header keamanan wajib: `X-Content-Type-Options: nosniff` di semua file; `Content-Security-Policy: sandbox` untuk HTML/XML/JS/SVG; HTML/XML/JS disajikan sebagai `text/plain; charset=utf-8`; SVG disajikan sebagai `image/svg+xml` + `sandbox` dan di UI **hanya** dirender lewat `<img>`.
   - Markdown disanitasi lewat DOMPurify lokal; `.docx` dirender ke `<iframe sandbox="">` via `mammoth.js` lokal.
3. **Single-Writer `seq` & PTY**:
   - Penulisan `session_messages` dan pemberian `seq` monoton per sesi hanya boleh dilakukan oleh satu batcher (`src/pty/batcher.rs`).
   - Saat resume sesi, penanda `ESC c` + `— sesi dilanjutkan <waktu> UTC —` dikirim & di-flush lewat batcher sebelum reader PTY mulai membaca proses baru.
   - Klaim resume bersifat atomik (`UPDATE sessions SET status='OPEN', ... WHERE id=? AND kind='INTERACTIVE' AND status IN ('CLOSED','DISCONNECTED')`) + rollback bila spawn gagal.
4. **Kolasi `utf8mb4_bin` pada `drive_items.rel_path`**:
   - MySQL 8 menandai kolom `utf8mb4_bin` sebagai `VARBINARY` di wire protocol. `src/db/drive.rs` mendecode kolom ini lewat `Vec<u8>` lalu mengonversi ke UTF-8 agar kompatibel dengan MySQL 8 dan MariaDB 10.11 tanpa mengubah kolasi case-sensitive.
5. **Perilaku `agy 1.5.18` (Hasil Probe Nyata)**:
   - Default args di `config.rs` & `config.toml.example`:
     - `default_args = ["--dangerously-skip-permissions"]`
     - `resume_args = ["--dangerously-skip-permissions", "-c"]`
     - `job_args = ["--dangerously-skip-permissions", "--output-format", "stream-json"]`
   - Flag `-c` (`--continue`) terbukti **per direktori (`cwd`)**, melanjutkan percakapan terakhir di direktori project itu (termasuk percakapan job headless bila job berjalan lebih baru daripada sesi interaktif di project yang sama).
   - Flag `-r <conversation_id>` dipakai untuk fitur **"Lanjutkan di sesi baru"** dari sesi `JOB` (ID diambil dari event `init`/`result` `stream-json`).
   - Workspace `project-N` adalah pemisahan organisasi, **BUKAN sandbox keamanan**, karena `--dangerously-skip-permissions` memberi `agy` izin akses penuh pada OS user. Wajib didokumentasikan jelas di `README.md`.

---

## 5. Lingkungan Pengembangan & Catatan Penting

### Windows (Lingkungan Utama Saat Ini)
- Toolchain: `x86_64-pc-windows-gnu` (llvm-mingw). **Selalu tambahkan ke PATH sebelum `cargo`**:
  ```powershell
  $env:PATH = "$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"
  ```
- PowerShell 5.1 tidak mendukung `&&`; gunakan baris baru + `if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }`.
- MySQL Laragon 8.4.3 berjalan di `127.0.0.1:3306`:
  - DB dev: `renderrail` (JANGAN disentuh dari test otomatis).
  - DB test: `renderrail_test` (dibuat & dimigrasi otomatis oleh `tests/common/mod.rs`).
- Build example sebelum test integrasi:
  ```powershell
  cargo build --example dummy_cli
  cargo test --features ssr
  ```
- File lokal yang **JANGAN pernah di-commit** (sudah di `.gitignore`): `.env`, `config.toml`, `.cargo/config.toml`.
- User mungkin sedang menjalankan `cargo leptos watch` di terminal terpisah (bisa menahan file lock sementara pada `target/`).

### Linux / WSL (Untuk Uji Mandiri User)
- MariaDB 10.11 sudah terpasang di WSL pada **port `3307`** (`/etc/mysql/mariadb.conf.d/99-renderrail-port.cnf`) agar tidak bentrok dengan MySQL Laragon Windows di port `3306`.
- Kredensial test WSL: `TEST_DATABASE_URL="mysql://rr_test:rr_test@127.0.0.1:3307/renderrail_test"`.
- Rust + `musl-tools` + `tmux` sudah terpasang di WSL (`~/.cargo/bin`). Perintah uji mandiri user di WSL:
  ```bash
  export PATH="$HOME/.cargo/bin:$PATH"
  export CARGO_TARGET_DIR="/tmp/rr_wsl_target"
  export TEST_DATABASE_URL="mysql://rr_test:rr_test@127.0.0.1:3307/renderrail_test"
  cd /mnt/d/RenderRail
  cargo build --example dummy_cli
  cargo test --features ssr,tmux
  ```

---

## 6. Item yang Belum Diverifikasi / Ditinggalkan untuk User

- Eksekusi penuh `cargo test --features ssr,tmux` di Linux/WSL setelah commit `f50229b` (user meminta pengujian Linux dihentikan agar bisa diuji sendiri).
- Build release target Linux musl (`x86_64-unknown-linux-musl`).
- Pengujian long-press di perangkat ponsel fisik (baru diuji via emulasi touch Chrome CDP 375×812).

---

## 7. Pekerjaan Berikutnya: V2-M6 Bagian B (Packaging Deploy & README)

Jangan mulai sebelum user menyetujui laporan V2-M6 Bagian A. Lingkup Bagian B:

1. Buat folder `deploy/` berisi template produksi yang bersih dan siap pakai:
   - `deploy/config.toml` — contoh konfigurasi produksi (`cookie_secure = true`, `allowed_origins` HTTPS eksplisit, `trusted_proxies = ["127.0.0.1"]`, `use_tmux = true`, `[workspace]`, `[agy]` dengan `default_args`/`resume_args`/`job_args`).
   - `deploy/renderrail.service` — unit systemd dengan user non-root terbatas (`User=renderrail`), **`KillMode=process`** (kritis agar `tmux` tidak ikut dimatikan saat service restart), `EnvironmentFile`, `WorkingDirectory`, hardening ringan yang tetap kompatibel dengan `agy` + `tmux`.
   - `deploy/Caddyfile` — reverse proxy HTTPS otomatis dengan dukungan WebSocket upgrade dan forwarding `X-Forwarded-For`.
   - `deploy/Dockerfile` — multi-stage build (builder Rust + `cargo-leptos` -> runtime slim/Debian dengan `tmux`, `ca-certificates`, `curl`, user non-root, menyalin binary `renderrail` + `target/site`).
   - `deploy/mysql-setup.sql` — pembuatan database `renderrail` (`utf8mb4_unicode_ci`) dan user terbatas dengan privilege minimal.
   - `deploy/backup.sh` — skrip backup aman `mysqldump --single-transaction` + arsip `./projects` (opsional) dengan retensi.
2. Buat/lengkapi `README.md`:
   - Arsitektur ringkas & fitur v2 (Workspace `project-N`, Live Files + Viewers lokal, Drive pin referensi, Lanjutkan Sesi, 1-klik installer `agy`).
   - Panduan dev lokal & produksi (setup MySQL, `renderrail hash-password`, login `agy` satu kali, konfigurasi `config.toml` & `.env`).
   - **Peringatan keamanan wajib**: `--dangerously-skip-permissions` aktif secara default untuk sesi/resume/job dan folder `project-N` **bukan sandbox keamanan** — wajib jalankan di user Linux terbatas atau container.
   - **Tuning Linux wajib**: cara menaikkan `fs.inotify.max_user_watches` bila file watcher fallback ke polling.
   - Panduan backup & restore, serta catatan atribusi `THIRD_PARTY_LICENSES` (zero CDN).
3. Verifikasi akhir (`git status`, tidak ada secret/config lokal yang ikut staged) dan commit bersih untuk **V2-M6 Bagian B**.
