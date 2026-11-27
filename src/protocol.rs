use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub created_at: String,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessageDto {
    pub seq: u64,
    pub direction: String,
    pub content: String,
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
        content: String,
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

    fn mk(seq: u64, content: &str) -> SessionMessageDto {
        SessionMessageDto {
            seq,
            direction: "out".into(),
            content: content.into(),
            created_at: "2026-01-01 00:00:00".into(),
        }
    }

    #[test]
    fn buffers_live_during_replay_and_dedupes() {
        let mut buf = ReplayBuffer::new();
        buf.on_replay_start();

        assert_eq!(buf.on_message(mk(1, "a"), true), ReplayAction::Emit(mk(1, "a")));
        // Live event seq=2 & seq=3 masuk saat replay belum selesai.
        assert_eq!(buf.on_message(mk(2, "b"), false), ReplayAction::Buffered);
        assert_eq!(buf.on_message(mk(3, "c"), false), ReplayAction::Buffered);
        // Replay mengirim seq=2 juga.
        assert_eq!(buf.on_message(mk(2, "b"), true), ReplayAction::Emit(mk(2, "b")));

        let end = buf.on_replay_end(2);
        assert!(!end.need_resync);
        assert_eq!(end.flushed, vec![mk(3, "c")]);
        assert_eq!(buf.last_seq(), 3);

        // Stale seq diabaikan, gap memicu resync.
        assert_eq!(buf.on_message(mk(3, "c"), false), ReplayAction::Ignore);
        assert_eq!(buf.on_message(mk(5, "e"), false), ReplayAction::NeedResync);
    }

    #[test]
    fn detects_gap_in_buffered_live_after_replay_end() {
        let mut buf = ReplayBuffer::new();
        buf.on_replay_start();
        assert_eq!(buf.on_message(mk(1, "a"), true), ReplayAction::Emit(mk(1, "a")));
        assert_eq!(buf.on_message(mk(4, "d"), false), ReplayAction::Buffered);

        let end = buf.on_replay_end(1);
        assert!(end.need_resync);
        assert!(end.flushed.is_empty());
        assert_eq!(buf.last_seq(), 1);
    }
}
