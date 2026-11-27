use std::collections::HashSet;

use leptos::prelude::*;

use crate::{
    app::components::{
        file_explorer::FileExplorer,
        file_viewer::{FileViewer, ViewerTab},
    },
    protocol::FileEntryDto,
};

/// Panel gabungan Live File Explorer + Multi-Tab Viewer yang terhubung ke `/ws/projects/:id/files`.
/// Mendukung layout desktop side-by-side dan layout mobile tab terpisah (`Files` / `Viewer`).
#[component]
pub fn WorkspaceFilesPanel(
    #[prop(into)] project_id: Signal<u64>,
    #[prop(optional)] mobile_view: Option<Signal<&'static str>>,
    #[prop(optional)] on_open_viewer: Option<Callback<()>>,
    #[prop(optional)] on_context_entry: Option<Callback<(FileEntryDto, i32, i32)>>,
) -> impl IntoView {
    let selected_path = RwSignal::new(Option::<String>::None);
    let changed_paths = RwSignal::new(HashSet::<String>::new());
    let refresh_tick = RwSignal::new(0u64);
    let watch_mode = RwSignal::new(String::from("live"));
    let tabs = RwSignal::new(Vec::<ViewerTab>::new());
    let active_key = RwSignal::new(Option::<(u64, String)>::None);
    let auto_refresh = RwSignal::new(true);

    // Koneksi WebSocket live file watcher per project.
    #[cfg(feature = "hydrate")]
    {
        use std::{cell::RefCell, rc::Rc};
        use wasm_bindgen::{closure::Closure, JsCast};
        use web_sys::{CloseEvent, MessageEvent, WebSocket};

        use crate::protocol::FileWatchServerMsg;

        Effect::new(move |_| {
            let pid = project_id.get();
            if pid == 0 {
                return;
            }

            let disposed = Rc::new(RefCell::new(false));
            let active_ws: Rc<RefCell<Option<WebSocket>>> = Rc::new(RefCell::new(None));
            let retry_timer: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));
            let closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> =
                Rc::new(RefCell::new(Vec::new()));

            #[allow(clippy::too_many_arguments)]
            fn connect_watch(
                pid: u64,
                disposed: Rc<RefCell<bool>>,
                active_ws: Rc<RefCell<Option<WebSocket>>>,
                retry_timer: Rc<RefCell<Option<i32>>>,
                closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>>,
                changed_paths: RwSignal<HashSet<String>>,
                refresh_tick: RwSignal<u64>,
                watch_mode: RwSignal<String>,
                tabs: RwSignal<Vec<ViewerTab>>,
                auto_refresh: RwSignal<bool>,
            ) {
                if *disposed.borrow() {
                    return;
                }
                let Some(win) = web_sys::window() else {
                    return;
                };
                let loc = win.location();
                let proto = loc.protocol().unwrap_or_else(|_| "http:".into());
                let host = loc.host().unwrap_or_default();
                let ws_proto = if proto == "https:" { "wss:" } else { "ws:" };
                let url = format!("{ws_proto}//{host}/ws/projects/{pid}/files");

                let Ok(ws) = WebSocket::new(&url) else {
                    return;
                };
                *active_ws.borrow_mut() = Some(ws.clone());
                closures.borrow_mut().clear();

                {
                    let cb = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
                        let Some(txt) = ev.data().as_string() else {
                            return;
                        };
                        let Ok(parsed) = serde_json::from_str::<FileWatchServerMsg>(&txt) else {
                            return;
                        };
                        match parsed {
                            FileWatchServerMsg::Ready { mode } => {
                                watch_mode.set(mode);
                            }
                            FileWatchServerMsg::Event { event } => {
                                if event.kind == "created"
                                    || event.kind == "modified"
                                    || event.kind == "renamed"
                                {
                                    changed_paths.update(|set| {
                                        set.insert(event.rel_path.clone());
                                    });
                                }
                                refresh_tick.update(|v| *v += 1);

                                if auto_refresh.get_untracked() {
                                    tabs.update(|list| {
                                        for t in list.iter_mut() {
                                            if t.project_id == pid
                                                && t.entry.rel_path == event.rel_path
                                            {
                                                t.revision += 1;
                                            }
                                        }
                                    });
                                }
                            }
                            FileWatchServerMsg::Resync => {
                                refresh_tick.update(|v| *v += 1);
                            }
                            FileWatchServerMsg::Pong => {}
                        }
                    });
                    ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
                    closures.borrow_mut().push(Box::new(cb));
                }

                {
                    let disposed_c = disposed.clone();
                    let active_ws_c = active_ws.clone();
                    let retry_timer_c = retry_timer.clone();
                    let closures_c = closures.clone();
                    let cb = Closure::<dyn FnMut(CloseEvent)>::new(move |_ev: CloseEvent| {
                        if *disposed_c.borrow() {
                            return;
                        }
                        if let Some(win) = web_sys::window() {
                            let d2 = disposed_c.clone();
                            let w2 = active_ws_c.clone();
                            let t2 = retry_timer_c.clone();
                            let c2 = closures_c.clone();
                            let tcb = Closure::once(move || {
                                *t2.borrow_mut() = None;
                                connect_watch(
                                    pid,
                                    d2,
                                    w2,
                                    t2,
                                    c2,
                                    changed_paths,
                                    refresh_tick,
                                    watch_mode,
                                    tabs,
                                    auto_refresh,
                                );
                            });
                            if let Ok(h) = win.set_timeout_with_callback_and_timeout_and_arguments_0(
                                tcb.as_ref().unchecked_ref(),
                                2500,
                            ) {
                                *retry_timer_c.borrow_mut() = Some(h);
                            }
                            tcb.forget();
                        }
                    });
                    ws.set_onclose(Some(cb.as_ref().unchecked_ref()));
                    closures.borrow_mut().push(Box::new(cb));
                }
            }

            connect_watch(
                pid,
                disposed.clone(),
                active_ws.clone(),
                retry_timer.clone(),
                closures.clone(),
                changed_paths,
                refresh_tick,
                watch_mode,
                tabs,
                auto_refresh,
            );

            let disposed_sv = StoredValue::new_local(disposed);
            let ws_sv = StoredValue::new_local(active_ws);
            let timer_sv = StoredValue::new_local(retry_timer);
            let closures_sv = StoredValue::new_local(closures);

            on_cleanup(move || {
                disposed_sv.with_value(|d| *d.borrow_mut() = true);
                timer_sv.with_value(|t| {
                    if let Some(h) = t.borrow_mut().take() {
                        if let Some(win) = web_sys::window() {
                            win.clear_timeout_with_handle(h);
                        }
                    }
                });
                ws_sv.with_value(|slot| {
                    if let Some(ws) = slot.borrow_mut().take() {
                        ws.set_onmessage(None);
                        ws.set_onclose(None);
                        let _ = ws.close();
                    }
                });
                closures_sv.with_value(|c| c.borrow_mut().clear());
            });
        });
    }

    let on_select_file = Callback::new(move |entry: FileEntryDto| {
        let pid = project_id.get_untracked();
        let key = (pid, entry.rel_path.clone());
        changed_paths.update(|s| {
            s.remove(&entry.rel_path);
        });
        tabs.update(|list| {
            if let Some(existing) = list
                .iter_mut()
                .find(|t| t.project_id == pid && t.entry.rel_path == entry.rel_path)
            {
                existing.entry = entry.clone();
                existing.revision += 1;
            } else {
                list.push(ViewerTab {
                    project_id: pid,
                    entry: entry.clone(),
                    revision: 1,
                });
            }
        });
        active_key.set(Some(key));
        if let Some(cb) = on_open_viewer {
            cb.run(());
        }
    });

    let on_close_tab = Callback::new(move |key: (u64, String)| {
        tabs.update(|list| {
            list.retain(|t| !(t.project_id == key.0 && t.entry.rel_path == key.1));
        });
        if active_key.get_untracked() == Some(key) {
            let next = tabs.with_untracked(|list| {
                list.last()
                    .map(|t| (t.project_id, t.entry.rel_path.clone()))
            });
            active_key.set(next);
        }
    });

    let pane_class = move || match mobile_view.map(|s| s.get()) {
        Some("files") => "files-panel-grid files-mobile-tree",
        Some("viewer") => "files-panel-grid files-mobile-viewer",
        _ => "files-panel-grid",
    };

    view! {
        <div class=pane_class>
            <div class="files-tree-col">
                {match on_context_entry {
                    Some(cb) => view! {
                        <FileExplorer
                            project_id=project_id
                            selected_path=selected_path
                            changed_paths=changed_paths
                            refresh_tick=refresh_tick
                            watch_mode=watch_mode
                            on_select_file=on_select_file
                            on_context_entry=cb
                        />
                    }.into_any(),
                    None => view! {
                        <FileExplorer
                            project_id=project_id
                            selected_path=selected_path
                            changed_paths=changed_paths
                            refresh_tick=refresh_tick
                            watch_mode=watch_mode
                            on_select_file=on_select_file
                        />
                    }.into_any(),
                }}
            </div>
            <div class="files-viewer-col">
                <FileViewer
                    tabs=tabs
                    active_key=active_key
                    auto_refresh=auto_refresh
                    on_close_tab=on_close_tab
                />
            </div>
        </div>
    }
}
