# AGENTS.md — RenderRail Engineering Guide

Panduan ini ditujukan bagi AI coding agent dan engineer yang mengerjakan repositori **RenderRail**. Ikuti arsitektur, invarian keamanan, dan konvensi di bawah ini sebelum mengubah kode.

---

## 1. Gambaran Sistem

**RenderRail** adalah aplikasi web *self-hosted* single-user dalam 1 binary Rust (**Leptos 0.8 + Axum 0.8 + MySQL 8 / MariaDB 10.11 + `portable-pty`**) untuk mengelola sesi interaktif dan antrean job headless **Antigravity CLI (`agy`)**.

### Peta Modul (`src/`)
- `src/main.rs` — Entry point server, CLI subcommand (`hash-password`), startup recovery, Axum router, graceful shutdown.
- `src/config.rs` — `AppConfig` (`config.toml` + override env) dan validasi startup.
- `src/state.rs` — `AppState` bersama untuk seluruh handler HTTP, WS, dan server functions.
- `src/protocol.rs` — DTO & protokol WebSocket (`SessionDto`, `JobDto`, `DriveItemDto`, `ReplayBuffer`, dll.).
- `src/auth/` — Hashing Argon2id (`password.rs`), cookie terenkripsi, validasi `Origin`, rate limiter berbasis `trusted_proxies`.
- `src/db/` — Akses database SQLx (`sessions.rs`, `messages.rs`, `jobs.rs`, `projects.rs`, `drive.rs`, `settings.rs`) + auto-migrate (`src/db/mod.rs`).
- `src/workspace/` — Alokasi atomik `project-N` (`allocator.rs`), path jail (`jail.rs`), baca direktori/file (`fs.rs`), live watcher (`watcher.rs`).
- `src/pty/` — `SessionManager`, wrapper `portable-pty`, single-writer `seq` batcher (`batcher.rs`), dukungan `tmux` (`tmux.rs`).
- `src/worker/` — `JobWorker` headless, parser `stream-json` (`detector.rs`), cleanup retensi (`cleanup.rs`).
- `src/installer/` — Deteksi & 1-klik installer `agy` via PTY read-only + dynamic binary override tanpa restart.
- `src/agy_check.rs` — Pemeriksaan status login `agy` non-interaktif.
- `src/routes/` — Endpoint HTTP/WS (`health.rs`, `ws.rs`, `ws_files.rs`, `files.rs`, `download.rs`).
- `src/server_fns/` — Leptos server functions (`auth`, `sessions`, `jobs`, `projects`, `files`, `drive`, `system`).
- `src/app/` — Frontend Leptos SSR/WASM (`mod.rs`, `layout.rs`, `components/`, `pages/`).
- `public/js/` & `public/vendor/` — Bridge JS dan seluruh library frontend lokal (**zero CDN**).
- `style/main.css` — Single stylesheet (design tokens, dark-first + light toggle, responsive desktop/mobile).

---

## 2. Invarian Arsitektur & Keamanan (WAJIB DIPERTAHANKAN)

1. **Autentikasi, CSRF/Origin, & Rate Limiter**
   - Semua route API, WebSocket (`/ws/sessions/{id}`, `/ws/projects/{id}/files`), dan server functions (kecuali `login` & `check_auth`) wajib memverifikasi cookie sesi terenkripsi (`state.auth.require_authenticated`).
   - Semua WebSocket dan POST sensitif wajib memvalidasi header `Origin` terhadap `server.allowed_origins` eksplisit (jangan pernah menyimpulkan dari header `Host`).
   - Rate limiter login hanya boleh membaca `X-Forwarded-For` jika IP peer termasuk dalam `server.trusted_proxies`.

2. **Path Jail & Penyajian File Aman**
   - Seluruh akses file (explorer, preview, raw serve, Drive pin, auto-pin job) wajib melewati `src/workspace/jail.rs` (`validate_relative_path`, `resolve_existing_in_root`, `rel_path_within_root`): menolak `..`, `.`, path absolut, drive/UNC Windows, reserved names Windows (`CON`, `NUL`, dll.), symlink escape keluar root project, dan panjang > 700 karakter.
   - Drive tidak memiliki endpoint file terpisah; semua konten disajikan melalui `GET /api/projects/{id}/files/{*path}` (`?download=1` untuk `Content-Disposition: attachment`).
   - Header keamanan wajib: `X-Content-Type-Options: nosniff` di semua file; `Content-Security-Policy: sandbox` untuk HTML/XML/JS/SVG; HTML/XML/JS disajikan sebagai `text/plain; charset=utf-8`; SVG disajikan sebagai `image/svg+xml` + `sandbox` dan di UI **hanya** dirender lewat `<img>`.
   - Markdown disanitasi via DOMPurify lokal; `.docx` dirender ke `<iframe sandbox="">` via `mammoth.js` lokal.

3. **Single-Writer `seq` & Siklus Hidup PTY**
   - Penulisan `session_messages` (`LONGBLOB` byte mentah PTY) dan pemberian `seq` monoton per sesi hanya boleh dilakukan oleh satu batcher (`src/pty/batcher.rs`).
   - Saat resume sesi, penanda `ESC c` + keterangan sesi dilanjutkan wajib dikirim dan di-flush lewat batcher sebelum reader PTY mulai membaca proses baru.
   - Klaim resume wajib atomik (`UPDATE sessions SET status='OPEN', ... WHERE id=? AND kind='INTERACTIVE' AND status IN ('CLOSED','DISCONNECTED')`) dengan rollback jika spawn gagal.

4. **Kompatibilitas MySQL 8 & MariaDB 10.11**
   - Kolom `drive_items.rel_path` memakai kolasi `utf8mb4_bin` (case-sensitive). Karena MySQL 8 menandai kolom ini sebagai `VARBINARY` di wire protocol, `src/db/drive.rs` wajib mendecode lewat `Vec<u8>` lalu mengonversi ke UTF-8.
   - Jangan me-rename file migrasi di `migrations/` yang sudah pernah dijalankan di DB eksisting tanpa rencana migrasi `_sqlx_migrations` yang eksplisit.

5. **Kebijakan Zero-CDN & Keamanan `agy`**
   - Jangan menambahkan `<script>` atau `<link>` ke CDN eksternal di `src/app/mod.rs`. Semua aset pihak ketiga harus dibundel lokal di `public/vendor/` dan dicatat di `THIRD_PARTY_LICENSES`.
   - Flag `-c` (`--continue`) pada `agy` bersifat per-direktori (`cwd`), dan `-r <conversation_id>` dipakai untuk melanjutkan sesi `JOB` ke sesi baru.
   - Jangan mengklaim folder `project-N` sebagai sandbox keamanan; dokumentasikan jelas risiko `--dangerously-skip-permissions`.

---

## 3. Konvensi Kode & Pengujian

- **Penamaan berbasis domain/fitur:** Gunakan nama file, test, simbol, komentar, dan pesan commit yang mendeskripsikan fitur/domain (mis. `tests/workspace_projects.rs`, `tests/drive.rs`). Hindari penamaan berbasis fase/milestone (`m1`, `m2`, `v2_m*`, dll.).
- **Isolasi Database Uji:** Semua integration test di `tests/` wajib memakai `tests/common/mod.rs` yang terhubung ke DB `renderrail_test` dan menolak DB dev `renderrail`. Jangan pernah menyentuh DB `renderrail` dari test otomatis.
- **File Rahasia/Lokal:** Jangan pernah men-stage atau meng-commit `.env`, `config.toml`, atau `.cargo/config.toml`.
- **Kompatibilitas PowerShell 5.1 (Windows):** Jangan mengandalkan operator `&&` di PowerShell 5.1; pisahkan perintah atau cek `$LASTEXITCODE`.

---

## 4. Perintah Build & Verifikasi

### Windows
```powershell
# Tambahkan jika memakai toolchain x86_64-pc-windows-gnu (llvm-mingw)
$env:PATH = "$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"

# Build & jalankan integration tests
cargo build --example dummy_cli
cargo test --features ssr

# Development server (SSR + WASM)
cargo leptos watch

# Release build
cargo leptos build --release
```

### Linux / WSL
```bash
export TEST_DATABASE_URL="mysql://rr_test:rr_test@127.0.0.1:3307/renderrail_test"
cargo build --example dummy_cli
cargo test --features ssr,tmux
```

### Checklist Sebelum Selesai
1. Pastikan `cargo check --tests --features ssr` / `cargo test --features ssr` lulus tanpa error.
2. Periksa `git status` agar tidak ada file rahasia (`.env`, `config.toml`) atau artefak sementara yang ikut ter-track.
3. Pastikan setiap perubahan pada endpoint/file serving tetap mematuhi seluruh invarian pada Bagian 2.
