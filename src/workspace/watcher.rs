use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use notify::{
    event::{CreateKind, ModifyKind, RemoveKind, RenameMode},
    Config as NotifyConfig, EventKind, PollWatcher, RecommendedWatcher, RecursiveMode,
};
use notify_debouncer_full::{
    new_debouncer, new_debouncer_opt, DebounceEventResult, Debouncer, FileIdMap, RecommendedCache,
};
use tokio::sync::broadcast;

use crate::{
    config::WorkspaceConfig,
    error::AppError,
    protocol::FileWatchEventDto,
    workspace::fs::is_ignored_rel_path,
};

enum ActiveDebouncer {
    #[allow(dead_code)]
    Native(Debouncer<RecommendedWatcher, RecommendedCache>),
    #[allow(dead_code)]
    Polling(Debouncer<PollWatcher, FileIdMap>),
}

pub struct ProjectWatchSubscription {
    pub mode: &'static str,
    pub rx: broadcast::Receiver<FileWatchEventDto>,
    _guard: Arc<ActiveProjectWatcher>,
}

struct ActiveProjectWatcher {
    mode: &'static str,
    tx: broadcast::Sender<FileWatchEventDto>,
    _debouncer: ActiveDebouncer,
}

/// Mengelola file watcher per project aktif secara lazy (watcher otomatis berhenti saat
/// seluruh klien WebSocket untuk project tersebut terputus).
/// Memakai `notify-debouncer-full` agar event rename terpasangkan, dengan fallback otomatis
/// ke `PollWatcher` bila inotify/watcher OS gagal.
pub struct ProjectWatcherHub {
    config: WorkspaceConfig,
    watchers: Mutex<HashMap<u64, Weak<ActiveProjectWatcher>>>,
    rename_hook: Option<Arc<dyn Fn(u64, String, String) + Send + Sync>>,
}

impl ProjectWatcherHub {
    pub fn new(config: WorkspaceConfig) -> Self {
        Self {
            config,
            watchers: Mutex::new(HashMap::new()),
            rename_hook: None,
        }
    }

    pub fn with_rename_hook(
        mut self,
        hook: Arc<dyn Fn(u64, String, String) + Send + Sync>,
    ) -> Self {
        self.rename_hook = Some(hook);
        self
    }

    pub fn subscribe(
        &self,
        project_id: u64,
        project_root: &Path,
    ) -> Result<ProjectWatchSubscription, AppError> {
        let mut map = self.watchers.lock().expect("watcher map lock poisoned");
        map.retain(|_, weak| weak.strong_count() > 0);

        if let Some(existing) = map.get(&project_id).and_then(Weak::upgrade) {
            return Ok(ProjectWatchSubscription {
                mode: existing.mode,
                rx: existing.tx.subscribe(),
                _guard: existing,
            });
        }

        let canon_root = fs::canonicalize(project_root).map_err(|e| {
            AppError::NotFound(format!(
                "Folder project '{}' tidak dapat dipantau: {e}",
                project_root.display()
            ))
        })?;

        let (tx, rx) = broadcast::channel::<FileWatchEventDto>(256);
        let debounce = Duration::from_millis(self.config.watch_debounce_ms.clamp(100, 2000));
        let ignore = self.config.watch_ignore.clone();
        let rename_hook = self.rename_hook.clone();

        let (mode, debouncer) = start_debouncer(
            project_id,
            canon_root,
            debounce,
            ignore,
            tx.clone(),
            rename_hook,
        )?;

        let active = Arc::new(ActiveProjectWatcher {
            mode,
            tx,
            _debouncer: debouncer,
        });
        map.insert(project_id, Arc::downgrade(&active));

        Ok(ProjectWatchSubscription {
            mode,
            rx,
            _guard: active,
        })
    }
}

fn start_debouncer(
    project_id: u64,
    canon_root: PathBuf,
    debounce: Duration,
    ignore: Vec<String>,
    tx: broadcast::Sender<FileWatchEventDto>,
    rename_hook: Option<Arc<dyn Fn(u64, String, String) + Send + Sync>>,
) -> Result<(&'static str, ActiveDebouncer), AppError> {
    let root_native = canon_root.clone();
    let ignore_native = ignore.clone();
    let tx_native = tx.clone();
    let hook_native = rename_hook.clone();

    let native_attempt = new_debouncer(debounce, None, move |res: DebounceEventResult| {
        handle_debounce_result(
            project_id,
            &root_native,
            &ignore_native,
            &tx_native,
            &hook_native,
            res,
        );
    })
    .and_then(|mut deb| {
        deb.watch(&canon_root, RecursiveMode::Recursive)?;
        Ok(deb)
    });

    match native_attempt {
        Ok(deb) => Ok(("native", ActiveDebouncer::Native(deb))),
        Err(err) => {
            tracing::warn!(
                project_id,
                root = %canon_root.display(),
                error = %err,
                "File watcher native gagal (di Linux periksa batas fs.inotify.max_user_watches); beralih ke fallback polling"
            );

            let poll_interval = debounce.max(Duration::from_millis(500));
            let notify_cfg = NotifyConfig::default().with_poll_interval(poll_interval);
            let root_poll = canon_root.clone();
            let mut poll_deb = new_debouncer_opt::<_, PollWatcher, FileIdMap>(
                debounce,
                None,
                move |res: DebounceEventResult| {
                    handle_debounce_result(
                        project_id,
                        &root_poll,
                        &ignore,
                        &tx,
                        &rename_hook,
                        res,
                    );
                },
                FileIdMap::new(),
                notify_cfg,
            )
            .map_err(|e| AppError::Internal(format!("Gagal memulai fallback PollWatcher: {e}")))?;

            poll_deb
                .watch(&canon_root, RecursiveMode::Recursive)
                .map_err(|e| {
                    AppError::Internal(format!("Gagal memantau folder project via polling: {e}"))
                })?;

            Ok(("polling", ActiveDebouncer::Polling(poll_deb)))
        }
    }
}

fn handle_debounce_result(
    project_id: u64,
    canon_root: &Path,
    ignore: &[String],
    tx: &broadcast::Sender<FileWatchEventDto>,
    rename_hook: &Option<Arc<dyn Fn(u64, String, String) + Send + Sync>>,
    res: DebounceEventResult,
) {
    let events = match res {
        Ok(ev) => ev,
        Err(errs) => {
            for e in errs {
                tracing::debug!(project_id, error = %e, "Error sementara pada file watcher");
            }
            return;
        }
    };

    for debounced in events {
        let ev = debounced.event;
        match ev.kind {
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if ev.paths.len() >= 2 => {
                let old_rel = to_rel_path(canon_root, &ev.paths[0]);
                let new_rel = to_rel_path(canon_root, &ev.paths[1]);
                if let (Some(old_p), Some(new_p)) = (old_rel, new_rel) {
                    if is_ignored_rel_path(&old_p, ignore) && is_ignored_rel_path(&new_p, ignore) {
                        continue;
                    }
                    if let Some(hook) = rename_hook {
                        hook(project_id, old_p.clone(), new_p.clone());
                    }
                    let _ = tx.send(FileWatchEventDto {
                        kind: "renamed".to_string(),
                        rel_path: new_p,
                        old_rel_path: Some(old_p),
                    });
                }
            }
            EventKind::Create(CreateKind::Any)
            | EventKind::Create(CreateKind::File)
            | EventKind::Create(CreateKind::Folder)
            | EventKind::Create(CreateKind::Other) => {
                emit_paths("created", canon_root, ignore, tx, &ev.paths);
            }
            EventKind::Remove(RemoveKind::Any)
            | EventKind::Remove(RemoveKind::File)
            | EventKind::Remove(RemoveKind::Folder)
            | EventKind::Remove(RemoveKind::Other) => {
                emit_paths("removed", canon_root, ignore, tx, &ev.paths);
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                emit_paths("removed", canon_root, ignore, tx, &ev.paths);
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                emit_paths("created", canon_root, ignore, tx, &ev.paths);
            }
            EventKind::Modify(_) => {
                emit_paths("modified", canon_root, ignore, tx, &ev.paths);
            }
            _ => {}
        }
    }
}

fn emit_paths(
    kind: &str,
    canon_root: &Path,
    ignore: &[String],
    tx: &broadcast::Sender<FileWatchEventDto>,
    paths: &[PathBuf],
) {
    for path in paths {
        if let Some(rel) = to_rel_path(canon_root, path) {
            if !is_ignored_rel_path(&rel, ignore) {
                let _ = tx.send(FileWatchEventDto {
                    kind: kind.to_string(),
                    rel_path: rel,
                    old_rel_path: None,
                });
            }
        }
    }
}

fn to_rel_path(canon_root: &Path, raw: &Path) -> Option<String> {
    let stripped: PathBuf = match raw.strip_prefix(canon_root) {
        Ok(p) => p.to_path_buf(),
        Err(_) => {
            // Pada Windows, event notify kadang tanpa prefix \\?\ sementara canon_root memakainya (atau sebaliknya).
            let root_owned = canon_root.to_string_lossy();
            let raw_owned = raw.to_string_lossy();
            let root_str = strip_verbatim(&root_owned);
            let raw_str = strip_verbatim(&raw_owned);
            Path::new(raw_str)
                .strip_prefix(Path::new(root_str))
                .ok()?
                .to_path_buf()
        }
    };

    let mut segs = Vec::new();
    for comp in stripped.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() {
            segs.push(s.into_owned());
        }
    }
    if segs.is_empty() {
        return None;
    }
    Some(segs.join("/"))
}

fn strip_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\").unwrap_or(s)
}
