use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStatusDto {
    pub agy_ready: bool,
    pub agy_skipped: bool,
    pub agy_message: Option<String>,
    pub tmux_available: bool,
    pub full_permission_mode: bool,
    pub interactive_full_permission: bool,
    pub job_full_permission: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallOutcomeDto {
    pub session_id: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub version: Option<String>,
    pub resolved_binary: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyStatusDto {
    pub installed: bool,
    pub version: Option<String>,
    pub binary_path: String,
    pub override_path: Option<String>,
    pub server_os: String,
    pub running_as_root: bool,
    pub install_shell: String,
    pub install_command: String,
    pub install_timeout_secs: u64,
    pub install_in_progress: bool,
    pub active_install_session_id: Option<String>,
    pub last_install_result: Option<InstallOutcomeDto>,
    pub auth_ready: bool,
    pub auth_skipped: bool,
    pub auth_message: Option<String>,
    pub interactive_full_permission: bool,
    pub job_full_permission: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDto {
    pub id: u64,
    pub dir_name: String,
    pub name: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub last_modified: Option<String>,
    pub created_at: String,
    pub session_count: i64,
    pub job_count: i64,
    pub active_session_count: i64,
    pub active_job_count: i64,
    pub dir_missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryDto {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    /// "dir" | "image" | "video" | "code" | "markdown" | "pdf" | "docx" | "binary"
    pub viewer_kind: String,
    pub ext: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListDto {
    pub project_id: u64,
    pub rel_dir: String,
    pub entries: Vec<FileEntryDto>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPreviewDto {
    pub rel_path: String,
    pub ext: String,
    pub size_bytes: u64,
    pub max_bytes: u64,
    pub too_large: bool,
    pub is_binary: bool,
    pub content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWatchEventDto {
    /// "created" | "modified" | "removed" | "renamed"
    pub kind: String,
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_rel_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileWatchServerMsg {
    Ready { mode: String },
    Event { event: FileWatchEventDto },
    Resync,
    Pong,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveItemDto {
    pub id: u64,
    pub project_id: u64,
    pub project_name: String,
    pub project_dir_name: String,
    pub rel_path: String,
    pub name: String,
    pub label: Option<String>,
    pub is_dir: bool,
    pub missing: bool,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    pub viewer_kind: String,
    pub ext: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub project_id: Option<u64>,
    pub project_name: Option<String>,
    pub project_dir_name: Option<String>,
    pub agy_conversation_id: Option<String>,
    pub resume_count: u32,
    pub last_resumed_at: Option<String>,
    pub project_interactive_session_count: i64,
    pub resume_uses_continue_flag: bool,
    pub full_permission_mode: bool,
    pub created_at: String,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDto {
    pub id: String,
    pub session_id: Option<String>,
    pub project_id: Option<u64>,
    pub project_name: Option<String>,
    pub project_dir_name: Option<String>,
    pub prompt: String,
    pub status: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub has_output: bool,
    pub output_filename: Option<String>,
    pub auto_pin_output: bool,
    pub full_permission_mode: bool,
    pub error: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub duration_secs: Option<i64>,
}

/// Pesan sesi yang digunakan pada API riwayat dan WebSocket.
/// - Untuk sesi `INTERACTIVE`: `data_b64` berisi byte mentah PTY (base64).
/// - Untuk sesi `JOB` (headless stream-json): `content` berisi teks/event terstruktur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessageDto {
    pub seq: u64,
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientWsMessage {
    Sync { last_seq: u64 },
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Ping,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerWsMessage {
    ReplayStart {
        from_seq: u64,
        status: String,
        kind: String,
    },
    Message {
        seq: u64,
        direction: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_b64: Option<String>,
        created_at: String,
        replay: bool,
    },
    ReplayEnd {
        last_seq: u64,
    },
    ResyncRequired {
        reason: String,
    },
    Closed {
        status: String,
    },
    Error {
        message: String,
    },
    Pong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayAction {
    Emit(SessionMessageDto),
    Buffered,
    Ignore,
    NeedResync,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayEndResult {
    pub flushed: Vec<SessionMessageDto>,
    pub need_resync: bool,
}

/// Menjaga urutan `seq` monoton di klien selama replay dan transisi ke live stream.
/// Event live yang tiba saat replay berlangsung ditahan sementara agar tidak ada
/// seq duplikat atau lompat.
#[derive(Debug, Default, Clone)]
pub struct ReplayBuffer {
    last_seq: u64,
    replaying: bool,
    pending_live: Vec<SessionMessageDto>,
}

impl ReplayBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn is_replaying(&self) -> bool {
        self.replaying
    }

    pub fn on_replay_start(&mut self) {
        self.replaying = true;
        self.pending_live.clear();
    }

    pub fn on_message(&mut self, msg: SessionMessageDto, is_replay: bool) -> ReplayAction {
        if msg.seq <= self.last_seq {
            return ReplayAction::Ignore;
        }

        if is_replay {
            self.last_seq = msg.seq;
            return ReplayAction::Emit(msg);
        }

        if self.replaying {
            self.pending_live.push(msg);
            return ReplayAction::Buffered;
        }

        if self.last_seq > 0 && msg.seq > self.last_seq + 1 {
            return ReplayAction::NeedResync;
        }
        if self.last_seq == 0 && msg.seq > 1 {
            return ReplayAction::NeedResync;
        }

        self.last_seq = msg.seq;
        ReplayAction::Emit(msg)
    }

    pub fn on_replay_end(&mut self, server_last_seq: u64) -> ReplayEndResult {
        self.replaying = false;
        if server_last_seq > self.last_seq {
            self.last_seq = server_last_seq;
        }

        let mut pending = std::mem::take(&mut self.pending_live);
        pending.sort_by_key(|m| m.seq);
        pending.dedup_by_key(|m| m.seq);

        let mut flushed = Vec::new();
        let mut need_resync = false;

        for msg in pending {
            if msg.seq <= self.last_seq {
                continue;
            }
            if msg.seq > self.last_seq + 1 {
                need_resync = true;
                break;
            }
            self.last_seq = msg.seq;
            flushed.push(msg);
        }

        ReplayEndResult {
            flushed,
            need_resync,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(seq: u64, b64: &str) -> SessionMessageDto {
        SessionMessageDto {
            seq,
            direction: "out".into(),
            content: None,
            data_b64: Some(b64.into()),
            created_at: "2026-01-01 00:00:00".into(),
        }
    }

    #[test]
    fn buffers_live_during_replay_and_dedupes() {
        let mut buf = ReplayBuffer::new();
        buf.on_replay_start();

        assert_eq!(buf.on_message(mk(1, "YQ=="), true), ReplayAction::Emit(mk(1, "YQ==")));
        assert_eq!(buf.on_message(mk(2, "Yg=="), false), ReplayAction::Buffered);
        assert_eq!(buf.on_message(mk(3, "Yw=="), false), ReplayAction::Buffered);
        assert_eq!(buf.on_message(mk(2, "Yg=="), true), ReplayAction::Emit(mk(2, "Yg==")));

        let end = buf.on_replay_end(2);
        assert!(!end.need_resync);
        assert_eq!(end.flushed, vec![mk(3, "Yw==")]);
        assert_eq!(buf.last_seq(), 3);

        assert_eq!(buf.on_message(mk(3, "Yw=="), false), ReplayAction::Ignore);
        assert_eq!(buf.on_message(mk(5, "ZQ=="), false), ReplayAction::NeedResync);
    }

    #[test]
    fn detects_gap_in_buffered_live_after_replay_end() {
        let mut buf = ReplayBuffer::new();
        buf.on_replay_start();
        assert_eq!(buf.on_message(mk(1, "YQ=="), true), ReplayAction::Emit(mk(1, "YQ==")));
        assert_eq!(buf.on_message(mk(4, "ZA=="), false), ReplayAction::Buffered);

        let end = buf.on_replay_end(1);
        assert!(end.need_resync);
        assert!(end.flushed.is_empty());
        assert_eq!(buf.last_seq(), 1);
    }
}
