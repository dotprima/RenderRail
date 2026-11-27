# RenderRail

**RenderRail** adalah aplikasi web *self-hosted* single-user (single binary Rust: Leptos 0.8 + Axum 0.8 + MySQL 8 + `portable-pty`) untuk menjalankan, memantau, dan mengelola **Antigravity CLI (`agy`)** dari desktop maupun ponsel.

---

## Fitur Utama

- **Terminal Interaktif Persisten**: Terminal web berbasis `xterm.js` lokal (byte mentah PTY, *resize* otomatis, *tail replay*, opsional `tmux` reattach di Linux/Unix) serta fitur **Lanjutkan Sesi** (`-c` per direktori kerja dan `-r <id>` untuk melanjutkan percakapan job di sesi baru).
- **Antrean Job Headless**: Menjalankan `agy -p <prompt> --output-format stream-json` lewat worker latar belakang dengan dukungan retry, cancel, timeout, startup recovery, dan unduhan output ber-HTTP Range (`200`/`206`/`416`).
- **Workspace Per Project (`project-N`)**: Alokasi direktori atomik per project dengan *path jail* ketat, live file explorer (`notify-debouncer-full` + fallback polling), serta multi-tab read-only viewers (CodeMirror 6, Markdown + DOMPurify, PDF.js, Mammoth `.docx`, media) yang seluruhnya dibundel lokal tanpa CDN.
- **Drive**: Pin referensi file/folder `(project_id, rel_path)` tanpa menyalin file, sinkronisasi rename otomatis (*best-effort*), status live dari disk, dan auto-pin output job opsional.
- **Deteksi & 1-Klik Installer `agy`**: Memeriksa status binary & login `agy`, serta menyediakan instalasi 1-klik lewat PTY read-only dengan *dynamic binary override* tanpa restart server.

---

## Arsitektur Singkat

```text
RenderRail/
├── Cargo.toml                 # Binary SSR (Axum + Leptos) & lib WASM hydrate
├── config.toml.example        # Template konfigurasi server, DB, workspace, agy, worker, PTY
├── .env.example               # Template variabel environment (DB & secret auth)
├── migrations/                # Migrasi SQL otomatis (sqlx::migrate!)
├── public/
│   ├── js/                    # Bridge lokal: theme.js, xterm_bridge.js, viewer_bridge.js
│   └── vendor/                # Seluruh library JS lokal (zero CDN)
├── style/main.css             # Design tokens & styling (dark-first + light toggle)
├── src/
│   ├── auth/                  # Argon2id password, encrypted cookie, Origin guard, rate limiter
│   ├── db/                    # Query MySQL/MariaDB (sessions, messages, jobs, projects, drive, settings)
│   ├── pty/                   # SessionManager, portable-pty, single-writer batcher, tmux
│   ├── worker/                # JobWorker headless, strict stream-json detector, retention cleanup
│   ├── workspace/             # Project allocator, path jail, file system, live watcher
│   ├── installer/             # 1-klik installer agy + override binary dinamis
│   ├── routes/                # Endpoint HTTP & WebSocket (healthz, ws, ws_files, files, download)
│   ├── server_fns/            # Leptos server functions
│   └── app/                   # UI Leptos (layout, components, 7 halaman)
└── tests/                     # Integration tests berbasis fitur/domain
```

---

## Prasyarat

- **Rust** toolchain terbaru + [`cargo-leptos`](https://github.com/leptos-rs/cargo-leptos) + target `wasm32-unknown-unknown`
- **MySQL 8+** atau **MariaDB 10.11+**
- **Antigravity CLI (`agy`)** sudah terpasang dan login (atau pasang lewat fitur 1-klik installer di UI)
- *(Opsional, Linux/Unix)* **`tmux`** untuk persistensi sesi PTY lintas restart server

---

## Instalasi & Menjalankan Secara Lokal

### 1. Siapkan Database
Buat database `renderrail` (charset `utf8mb4`, kolasi `utf8mb4_unicode_ci`). Tabel akan dimigrasi otomatis saat server pertama kali dijalankan.

### 2. Salin Konfigurasi & Environment
```powershell
# Windows (PowerShell)
Copy-Item config.toml.example config.toml
Copy-Item .env.example .env
```
```bash
# Linux / macOS
cp config.toml.example config.toml
cp .env.example .env
```

### 3. Generate Password Hash & Isi `.env`
Buat hash Argon2 untuk password login single-user:
```powershell
cargo run --bin renderrail --features ssr -- hash-password
```
*(Bisa juga non-interaktif lewat `--stdin`: `echo "password-anda" | renderrail hash-password --stdin`.)*

Masukkan hasilnya ke `.env` (wajib diapit tanda kutip tunggal `'...'` agar karakter `$` pada hash Argon2 tidak dianggap variabel):
```env
DATABASE_URL=mysql://root:@127.0.0.1:3306/renderrail
RENDERRAIL_PASSWORD_HASH='$argon2id$v=19$...'
RENDERRAIL_SESSION_SECRET='isi-dengan-string-acak-minimal-32-karakter'
```

### 4. Jalankan Server

**Mode Development (hot-reload SSR + WASM):**
```powershell
cargo leptos watch
```

**Mode Release:**
```powershell
cargo leptos build --release
.\target\release\renderrail.exe   # Linux/macOS: ./target/release/renderrail
```

Buka browser ke `http://127.0.0.1:3000`.

> **Catatan Windows (toolchain GNU):** Jika memakai toolchain `x86_64-pc-windows-gnu` (`llvm-mingw`), pastikan folder bin-nya masuk `PATH` sebelum menjalankan `cargo`:
> ```powershell
> $env:PATH = "$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"
> ```

---

## Reset Password

Password tidak disimpan di database, melainkan dibaca dari `RENDERRAIL_PASSWORD_HASH` di `.env`:

1. Jalankan `renderrail hash-password` (atau `cargo run --bin renderrail --features ssr -- hash-password`).
2. Ganti nilai `RENDERRAIL_PASSWORD_HASH` di `.env` dengan hash baru (diapit tanda kutip tunggal `'...'`).
3. *(Opsional)* Ubah juga `RENDERRAIL_SESSION_SECRET` (min. 32 karakter) jika ingin memaksa seluruh sesi/cookie login lama otomatis logout.
4. Restart server RenderRail.

---

## Menjalankan Pengujian

Integration test otomatis memakai database terpisah **`renderrail_test`** (dan menolak berjalan pada DB `renderrail` dev untuk mencegah kehilangan data).

```powershell
# Windows
cargo build --example dummy_cli
cargo test --features ssr
```

```bash
# Linux / WSL (dengan fitur tmux)
export TEST_DATABASE_URL="mysql://rr_test:rr_test@127.0.0.1:3307/renderrail_test"
cargo build --example dummy_cli
cargo test --features ssr,tmux
```

---

## Peringatan Keamanan & Catatan Produksi

> **PERINGATAN:** Secara default, konfigurasi `[agy]` menyertakan flag `--dangerously-skip-permissions` untuk sesi interaktif, resume, dan job headless. Folder `project-N` adalah **pemisahan organisasi, BUKAN sandbox keamanan** — proses `agy` tetap memiliki izin akses sesuai user OS yang menjalankan RenderRail.
>
> Untuk penggunaan produksi:
> - Jalankan RenderRail di bawah **user Linux non-root terbatas** atau di dalam **container**.
> - Pasang di belakang reverse proxy HTTPS (Caddy/nginx) dengan `cookie_secure = true`, `allowed_origins` HTTPS eksplisit, dan `trusted_proxies` yang tepat.
> - Jangan pernah meng-commit `.env` atau `config.toml`.

### Tuning Linux
- **File Watcher (`inotify`):** Jika project memiliki banyak file dan live watcher turun ke mode polling, naikkan batas inotify:
  ```bash
  echo "fs.inotify.max_user_watches=524288" | sudo tee -a /etc/sysctl.conf
  sudo sysctl -p
  ```
- **Systemd + `tmux`:** Gunakan `KillMode=process` pada unit systemd agar sesi `tmux` yang masih aktif tidak ikut dimatikan saat service RenderRail di-restart.
- **Backup:** Lakukan backup berkala dengan `mysqldump --single-transaction renderrail` beserta arsip folder workspace (`./projects`).

---

## Lisensi Pihak Ketiga

Seluruh library frontend (xterm.js, CodeMirror 6, marked, DOMPurify, pdfjs-dist, mammoth) dibundel secara lokal di `public/vendor/` tanpa memuat skrip dari CDN eksternal. Rincian lisensi tersedia di [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
