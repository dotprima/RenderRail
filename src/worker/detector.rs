use std::{
    collections::HashMap,
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};

use serde_json::Value;

use crate::{config::WorkerConfig, error::AppError, workspace::jail::is_within_root};

#[derive(Debug, Clone)]
pub struct FileSnapshotEntry {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct DetectionContext {
    pub exit_code: Option<i32>,
    pub reported_output_path: Option<String>,
    /// Diisi bila baris `result` stream-json menyatakan `status == "ERROR"` atau `finished_reason == "error"`.
    pub stream_result_error: Option<String>,
    pub last_error: Option<String>,
    pub output_dir: PathBuf,
    pub baseline_files: HashMap<PathBuf, FileSnapshotEntry>,
    pub observed_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionOutcome {
    Completed { output_path: Option<String> },
    Failed { reason: String },
}

pub trait CompletionDetector: Send + Sync {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a DetectionContext,
    ) -> Pin<Box<dyn Future<Output = CompletionOutcome> + Send + 'a>>;
}

/// Strategi default untuk job queue: memeriksa exit code proses headless `agy` (0 = sukses),
/// serta mendeteksi path file output bila ada di event stream-json atau file baru di `output_dir`.
pub struct ExitCodeDetector;

impl CompletionDetector for ExitCodeDetector {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a DetectionContext,
    ) -> Pin<Box<dyn Future<Output = CompletionOutcome> + Send + 'a>> {
        Box::pin(async move {
            // Baris `result` berstatus ERROR / finished_reason=error wajib menggagalkan job
            // walau exit code proses 0.
            if let Some(ref stream_err) = ctx.stream_result_error {
                let reason = match ctx.exit_code {
                    Some(code) => format!("Stream result gagal (exit {code}): {stream_err}"),
                    None => format!("Stream result gagal: {stream_err}"),
                };
                return CompletionOutcome::Failed { reason };
            }

            // Sebaliknya, exit code non-zero selalu dianggap gagal walau ada baris `result` sukses.
            match ctx.exit_code {
                Some(0) => {
                    let candidate = detect_output_candidate(ctx);
                    CompletionOutcome::Completed {
                        output_path: candidate.map(|p| p.to_string_lossy().into_owned()),
                    }
                }
                Some(code) => {
                    let detail = ctx
                        .last_error
                        .as_deref()
                        .map(|e| format!("Proses gagal (exit {code}): {e}"))
                        .unwrap_or_else(|| format!("Proses keluar dengan exit code {code}"));
                    CompletionOutcome::Failed { reason: detail }
                }
                None => CompletionOutcome::Failed {
                    reason: ctx
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "Proses dihentikan tanpa exit code".into()),
                },
            }
        })
    }
}

/// Verifikasi kedua opsional: setelah detektor utama menyatakan selesai,
/// memastikan file output ada di dalam `output_dir`, berukuran > 0, dan ukurannya stabil.
pub struct OutputFileVerifier {
    inner: Arc<dyn CompletionDetector>,
    stable_duration: Duration,
}

impl OutputFileVerifier {
    pub fn new(inner: Arc<dyn CompletionDetector>, stable_duration: Duration) -> Self {
        Self {
            inner,
            stable_duration,
        }
    }
}

impl CompletionDetector for OutputFileVerifier {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a DetectionContext,
    ) -> Pin<Box<dyn Future<Output = CompletionOutcome> + Send + 'a>> {
        Box::pin(async move {
            let outcome = self.inner.evaluate(ctx).await;
            let CompletionOutcome::Completed { output_path } = outcome else {
                return outcome;
            };

            let candidate = output_path
                .as_deref()
                .map(PathBuf::from)
                .or_else(|| detect_output_candidate(ctx));

            let Some(raw_path) = candidate else {
                return CompletionOutcome::Failed {
                    reason: "Verifikasi output gagal: tidak ditemukan file output di output_dir"
                        .into(),
                };
            };

            let safe_path = match resolve_safe_output_path(&ctx.output_dir, &raw_path) {
                Ok(p) => p,
                Err(err) => {
                    return CompletionOutcome::Failed {
                        reason: format!("Verifikasi output gagal: {err}"),
                    };
                }
            };

            let wait = self.stable_duration.max(Duration::from_millis(50));
            let mut prev_size = match fs::metadata(&safe_path) {
                Ok(m) if m.is_file() => m.len(),
                _ => {
                    return CompletionOutcome::Failed {
                        reason: "Verifikasi output gagal: file tidak dapat dibaca".into(),
                    };
                }
            };

            // Cek stabilitas ukuran maksimal 3 siklus.
            for _ in 0..3 {
                tokio::time::sleep(wait).await;
                let cur_size = match fs::metadata(&safe_path) {
                    Ok(m) if m.is_file() => m.len(),
                    _ => {
                        return CompletionOutcome::Failed {
                            reason: "Verifikasi output gagal: file hilang saat dicek".into(),
                        };
                    }
                };
                if cur_size > 0 && cur_size == prev_size {
                    return CompletionOutcome::Completed {
                        output_path: Some(safe_path.to_string_lossy().into_owned()),
                    };
                }
                prev_size = cur_size;
            }

            CompletionOutcome::Failed {
                reason: "Verifikasi output gagal: file kosong atau ukurannya belum stabil".into(),
            }
        })
    }
}

/// Detektor penanda prompt khusus untuk sesi interaktif (bukan default job queue).
pub struct PromptMarkerDetector {
    marker: String,
}

impl PromptMarkerDetector {
    pub fn new(marker: impl Into<String>) -> Self {
        Self {
            marker: marker.into(),
        }
    }
}

impl CompletionDetector for PromptMarkerDetector {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a DetectionContext,
    ) -> Pin<Box<dyn Future<Output = CompletionOutcome> + Send + 'a>> {
        Box::pin(async move {
            if self.marker.is_empty() {
                return CompletionOutcome::Failed {
                    reason: "prompt_marker belum dikonfigurasi".into(),
                };
            }
            if ctx
                .observed_text
                .as_deref()
                .map(|t| t.contains(&self.marker))
                .unwrap_or(false)
            {
                let candidate = detect_output_candidate(ctx);
                CompletionOutcome::Completed {
                    output_path: candidate.map(|p| p.to_string_lossy().into_owned()),
                }
            } else {
                CompletionOutcome::Failed {
                    reason: "Penanda prompt selesai tidak ditemukan pada output".into(),
                }
            }
        })
    }
}

pub fn build_detector(cfg: &WorkerConfig) -> Arc<dyn CompletionDetector> {
    let primary: Arc<dyn CompletionDetector> = Arc::new(ExitCodeDetector);
    if cfg.verify_output_file {
        Arc::new(OutputFileVerifier::new(
            primary,
            Duration::from_millis(cfg.output_file_stable_ms),
        ))
    } else {
        primary
    }
}

/// Memastikan `candidate` benar-benar berada di dalam `output_dir` setelah canonicalize
/// menggunakan path jail (menolak `..`, path keluar root, maupun symlink escape).
pub fn resolve_safe_output_path(output_dir: &Path, candidate: &Path) -> Result<PathBuf, AppError> {
    let canon_file = is_within_root(output_dir, candidate)?;
    if !canon_file.is_file() {
        return Err(AppError::NotFound("Path output bukan file reguler".into()));
    }
    Ok(canon_file)
}

pub fn snapshot_output_dir(output_dir: &Path) -> HashMap<PathBuf, FileSnapshotEntry> {
    let mut map = HashMap::new();
    let Ok(canon_dir) = fs::canonicalize(output_dir) else {
        return map;
    };
    collect_files_recursive(&canon_dir, 0, &mut map);
    map
}

fn collect_files_recursive(
    dir: &Path,
    depth: usize,
    out: &mut HashMap<PathBuf, FileSnapshotEntry>,
) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            if let Ok(canon) = fs::canonicalize(&path) {
                out.insert(
                    canon,
                    FileSnapshotEntry {
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    },
                );
            }
        } else if meta.is_dir() {
            collect_files_recursive(&path, depth + 1, out);
        }
    }
}

fn detect_output_candidate(ctx: &DetectionContext) -> Option<PathBuf> {
    if let Some(ref reported) = ctx.reported_output_path {
        if let Ok(safe) = resolve_safe_output_path(&ctx.output_dir, Path::new(reported)) {
            return Some(safe);
        }
    }

    let current = snapshot_output_dir(&ctx.output_dir);
    let mut newest: Option<(PathBuf, Option<SystemTime>)> = None;

    for (path, info) in current {
        let changed = match ctx.baseline_files.get(&path) {
            None => true,
            Some(prev) => prev.size != info.size || prev.modified != info.modified,
        };
        if !changed || info.size == 0 {
            continue;
        }
        let replace = match &newest {
            None => true,
            Some((_, prev_time)) => info.modified >= *prev_time,
        };
        if replace {
            newest = Some((path, info.modified));
        }
    }

    newest.map(|(p, _)| p)
}

#[derive(Debug, Default)]
pub struct ParsedStreamEvent {
    pub conversation_id: Option<String>,
    pub output_path: Option<String>,
    pub error_message: Option<String>,
    /// True jika event `result` secara eksplisit menyatakan gagal (`status: ERROR` atau `finished_reason: error`).
    pub result_failed: bool,
}

/// Parse satu baris NDJSON `stream-json` dari `agy` untuk mengekstrak path output atau pesan error.
/// Mendukung format aktual `agy` (`{"event":"step_update"| "result", ...}`) maupun format generik (`{"type":...}`).
pub fn parse_stream_json_line(line: &str) -> ParsedStreamEvent {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return ParsedStreamEvent::default();
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return ParsedStreamEvent::default();
    };

    let mut out = ParsedStreamEvent::default();

    // Ekstrak conversation_id dari event `init` / top-level atau `result.conversation_id`.
    if let Some(cid) = val
        .get("conversation_id")
        .and_then(Value::as_str)
        .or_else(|| val.pointer("/result/conversation_id").and_then(Value::as_str))
    {
        let trimmed = cid.trim();
        if !trimmed.is_empty() && trimmed.chars().count() <= 64 {
            out.conversation_id = Some(trimmed.to_string());
        }
    }

    // 1. Format top-level langsung (generik / dummy_cli)
    for key in ["output_path", "file_path", "video_path"] {
        if let Some(s) = val.get(key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                out.output_path = Some(s.trim().to_string());
                break;
            }
        }
    }

    // 2. Format aktual `agy 1.5+` berbasis kolom `"event"`
    if let Some(event) = val.get("event").and_then(Value::as_str) {
        match event {
            "step_update" => {
                if let Some(su) = val.get("step_update") {
                    let is_done = su
                        .get("state")
                        .and_then(Value::as_str)
                        .map(|s| s.eq_ignore_ascii_case("DONE"))
                        .unwrap_or(false);
                    let tool_name = su
                        .get("tool_name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_write_tool = matches!(
                        tool_name,
                        "write_file" | "write_to_file" | "replace_file_content"
                    );
                    if is_done && is_write_tool {
                        if let Some(params) = su.pointer("/tool_info/parameters") {
                            for key in ["Path", "path", "TargetFile", "output_path", "file_path"] {
                                if let Some(p) = params.get(key).and_then(Value::as_str) {
                                    if !p.trim().is_empty() {
                                        out.output_path = Some(p.trim().to_string());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "result" => {
                if let Some(res) = val.get("result") {
                    for key in ["output_path", "file_path", "video_path"] {
                        if let Some(p) = res.get(key).and_then(Value::as_str) {
                            if !p.trim().is_empty() {
                                out.output_path = Some(p.trim().to_string());
                                break;
                            }
                        }
                    }
                    let status_err = res
                        .get("status")
                        .and_then(Value::as_str)
                        .map(|s| s.eq_ignore_ascii_case("ERROR"))
                        .unwrap_or(false);
                    let finished_err = res
                        .get("finished_reason")
                        .and_then(Value::as_str)
                        .map(|s| s.eq_ignore_ascii_case("error"))
                        .unwrap_or(false);
                    if status_err || finished_err {
                        out.result_failed = true;
                        for key in ["error", "message", "detail"] {
                            if let Some(msg) = res.get(key).and_then(Value::as_str) {
                                if !msg.trim().is_empty() {
                                    // Ambil baris pertama agar pesan ringkas dan mudah dibaca di UI.
                                    let first_line = msg.lines().next().unwrap_or(msg).trim();
                                    out.error_message = Some(first_line.to_string());
                                    break;
                                }
                            }
                        }
                        if out.error_message.is_none() {
                            out.error_message =
                                Some("Event result melaporkan status ERROR".to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let is_result_type = val
        .get("type")
        .and_then(Value::as_str)
        .map(|t| t.eq_ignore_ascii_case("result"))
        .unwrap_or(false);
    let top_status_err = val
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.eq_ignore_ascii_case("error"))
        .unwrap_or(false)
        || val
            .get("finished_reason")
            .and_then(Value::as_str)
            .map(|s| s.eq_ignore_ascii_case("error"))
            .unwrap_or(false);
    let is_err_type = val
        .get("type")
        .and_then(Value::as_str)
        .map(|t| t.eq_ignore_ascii_case("error"))
        .unwrap_or(false)
        || val.get("is_error").and_then(Value::as_bool).unwrap_or(false)
        || (is_result_type && top_status_err);

    if is_result_type && (top_status_err || val.get("is_error").and_then(Value::as_bool).unwrap_or(false)) {
        out.result_failed = true;
    }

    if is_err_type && out.error_message.is_none() {
        for key in ["message", "error", "detail"] {
            if let Some(s) = val.get(key).and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    out.error_message = Some(s.trim().to_string());
                    break;
                }
            }
        }
        if out.result_failed && out.error_message.is_none() {
            out.error_message = Some("Event result melaporkan status ERROR".to_string());
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stream_json_output_and_error() {
        let ev1 = parse_stream_json_line(r#"{"type":"result","output_path":"output/clip.mp4"}"#);
        assert_eq!(ev1.output_path.as_deref(), Some("output/clip.mp4"));
        assert!(ev1.error_message.is_none());

        let ev2 = parse_stream_json_line(r#"{"type":"error","message":"quota exceeded"}"#);
        assert_eq!(ev2.error_message.as_deref(), Some("quota exceeded"));

        // Format aktual agy 1.5.18: step_update write_file & result ERROR
        let ev3 = parse_stream_json_line(
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"C:\\tmp\\probe_out.txt"}}}}"#,
        );
        assert_eq!(ev3.output_path.as_deref(), Some(r"C:\tmp\probe_out.txt"));
        assert!(ev3.error_message.is_none());

        let ev4 = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"invalid model selection\nAvailable models:","finished_reason":"error"}}"#,
        );
        assert!(ev4.result_failed);
        assert_eq!(ev4.error_message.as_deref(), Some("invalid model selection"));
    }

    #[tokio::test]
    async fn exit_code_detector_fails_on_stream_result_error_even_with_exit_0() {
        let det = ExitCodeDetector;
        let ctx = DetectionContext {
            exit_code: Some(0),
            reported_output_path: None,
            stream_result_error: Some("model quota exceeded".into()),
            last_error: None,
            output_dir: std::env::temp_dir(),
            baseline_files: HashMap::new(),
            observed_text: None,
        };
        assert!(
            matches!(det.evaluate(&ctx).await, CompletionOutcome::Failed { .. }),
            "result ERROR harus dianggap gagal walau exit code 0"
        );
    }

    #[tokio::test]
    async fn exit_code_detector_fails_on_nonzero_exit_even_without_stream_error() {
        let det = ExitCodeDetector;
        let ctx = DetectionContext {
            exit_code: Some(1),
            reported_output_path: None,
            stream_result_error: None,
            last_error: None,
            output_dir: std::env::temp_dir(),
            baseline_files: HashMap::new(),
            observed_text: None,
        };
        assert!(
            matches!(det.evaluate(&ctx).await, CompletionOutcome::Failed { .. }),
            "exit code non-zero tidak boleh dianggap sukses walau ada event result"
        );
    }

    #[test]
    fn rejects_path_traversal_outside_output_dir() {
        let tmp = std::env::temp_dir().join("renderrail_path_guard_test");
        let out_dir = tmp.join("out");
        let outside_file = tmp.join("secret.txt");
        let inside_file = out_dir.join("video.mp4");

        let _ = fs::create_dir_all(&out_dir);
        fs::write(&outside_file, b"secret").unwrap();
        fs::write(&inside_file, b"video").unwrap();

        assert!(resolve_safe_output_path(&out_dir, &inside_file).is_ok());
        assert!(resolve_safe_output_path(&out_dir, Path::new("video.mp4")).is_ok());
        assert!(resolve_safe_output_path(&out_dir, &outside_file).is_err());
        assert!(resolve_safe_output_path(&out_dir, Path::new("../secret.txt")).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn prompt_marker_detector_checks_marker() {
        let det = PromptMarkerDetector::new("DONE>");
        let ok_ctx = DetectionContext {
            exit_code: None,
            reported_output_path: None,
            stream_result_error: None,
            last_error: None,
            output_dir: std::env::temp_dir(),
            baseline_files: HashMap::new(),
            observed_text: Some("working...\nDONE>".into()),
        };
        assert!(matches!(
            det.evaluate(&ok_ctx).await,
            CompletionOutcome::Completed { .. }
        ));

        let fail_ctx = DetectionContext {
            observed_text: Some("still running".into()),
            ..ok_ctx
        };
        assert!(matches!(
            det.evaluate(&fail_ctx).await,
            CompletionOutcome::Failed { .. }
        ));
    }
}
