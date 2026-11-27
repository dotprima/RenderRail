use std::collections::HashSet;

use leptos::prelude::*;

use crate::{
    app::components::{
        file_explorer::FileExplorer,
        file_viewer::{project_file_url, FileViewer, ViewerTab},
    },
    protocol::FileEntryDto,
    server_fns::drive::{list_project_pinned_paths, pin_drive_item, unpin_drive_item_by_path},
};

#[derive(Clone, PartialEq)]
struct ContextMenuState {
    entry: FileEntryDto,
    x: i32,
    y: i32,
    opened_at_ms: f64,
}

#[cfg(feature = "hydrate")]
mod clip_ffi {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = copyText)]
        pub fn copy_text(text: &str);
    }
}

/// Panel gabungan Live File Explorer + Multi-Tab Viewer + menu klik kanan/long-press Drive
/// yang terhubung ke `/ws/projects/:id/files`.
#[component]
pub fn WorkspaceFilesPanel(
    #[prop(into)] project_id: Signal<u64>,
    #[prop(optional)] mobile_view: Option<Signal<&'static str>>,
    #[prop(optional)] on_open_viewer: Option<Callback<()>>,
) -> impl IntoView {
    let selected_path = RwSignal::new(Option::<String>::None);
    let changed_paths = RwSignal::new(HashSet::<String>::new());
    let expanded_dirs = RwSignal::new(HashSet::<String>::new());
    let pinned_paths = RwSignal::new(HashSet::<String>::new());
    let refresh_tick = RwSignal::new(0u64);
    let pin_tick = RwSignal::new(0u64);
    let watch_mode = RwSignal::new(String::from("live"));
    let tabs = RwSignal::new(Vec::<ViewerTab>::new());
    let active_key = RwSignal::new(Option::<(u64, String)>::None);
    let auto_refresh = RwSignal::new(true);
    let ctx_menu = RwSignal::new(Option::<ContextMenuState>::None);
    let notice = RwSignal::new(Option::<(bool, String)>::None);

    let pins_res = Resource::new(
        move || (project_id.get(), pin_tick.get(), refresh_tick.get()),
        |(pid, _, _)| async move {
            if pid == 0 {
                return Ok(Vec::new());
            }
            list_project_pinned_paths(pid).await
        },
    );

    Effect::new(move |_| {
        if let Some(Ok(paths)) = pins_res.get() {
            pinned_paths.set(paths.into_iter().collect());
        }
    });

    let pin_action = Action::new(move |(pid, rel_path): &(u64, String)| {
        let pid = *pid;
        let rel_path = rel_path.clone();
        async move { pin_drive_item(pid, rel_path, None).await }
    });

    let unpin_action = Action::new(move |(pid, rel_path): &(u64, String)| {
        let pid = *pid;
        let rel_path = rel_path.clone();
        async move { unpin_drive_item_by_path(pid, rel_path).await }
    });

    Effect::new(move |_| {
        if let Some(res) = pin_action.value().get() {
            match res {
                Ok(item) => {
                    pinned_paths.update(|s| {
                        s.insert(item.rel_path.clone());
                    });
                    pin_tick.update(|v| *v += 1);
                    notice.set(Some((false, format!("Ditambahkan ke Drive: {}", item.rel_path))));
                }
                Err(err) => {
                    let msg = err
                        .to_string()
                        .strip_prefix("error running server function: ")
                        .unwrap_or(&err.to_string())
                        .to_string();
                    notice.set(Some((true, msg)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(res) = unpin_action.value().get() {
            match res {
                Ok(()) => {
                    pin_tick.update(|v| *v += 1);
                    notice.set(Some((false, "Pin dihapus dari Drive.".to_string())));
                }
                Err(err) => {
                    let msg = err
                        .to_string()
                        .strip_prefix("error running server function: ")
                        .unwrap_or(&err.to_string())
                        .to_string();
                    notice.set(Some((true, msg)));
                }
            }
        }
    });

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
                active_key: RwSignal<Option<(u64, String)>>,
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

                                if event.kind == "renamed" {
                                    if let Some(old_path) = event.old_rel_path.as_deref() {
                                        let mut active_moved = false;
                                        tabs.update(|list| {
                                            for t in list.iter_mut() {
                                                if t.project_id == pid
                                                    && t.entry.rel_path == old_path
                                                {
                                                    t.entry.rel_path = event.rel_path.clone();
                                                    t.entry.name = event
                                                        .rel_path
                                                        .rsplit('/')
                                                        .next()
                                                        .unwrap_or(&event.rel_path)
                                                        .to_string();
                                                    t.revision += 1;
                                                    if active_key.get_untracked()
                                                        == Some((pid, old_path.to_string()))
                                                    {
                                                        active_moved = true;
                                                    }
                                                }
                                            }
                                        });
                                        if active_moved {
                                            active_key.set(Some((pid, event.rel_path.clone())));
                                        }
                                    }
                                }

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
                                    active_key,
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
                active_key,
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

    let on_context_entry = Callback::new(move |(entry, x, y): (FileEntryDto, i32, i32)| {
        let (clamped_x, clamped_y) = clamp_menu_pos(x, y);
        #[cfg(feature = "hydrate")]
        let now_ms = js_sys::Date::now();
        #[cfg(not(feature = "hydrate"))]
        let now_ms = 0.0;
        ctx_menu.set(Some(ContextMenuState {
            entry,
            x: clamped_x,
            y: clamped_y,
            opened_at_ms: now_ms,
        }));
    });

    let pane_class = move || match mobile_view.map(|s| s.get()) {
        Some("files") => "files-panel-grid files-mobile-tree",
        Some("viewer") => "files-panel-grid files-mobile-viewer",
        _ => "files-panel-grid",
    };

    view! {
        <div class=pane_class>
            <div class="files-tree-col">
                {move || notice.get().map(|(is_err, msg)| view! {
                    <div class=if is_err { "files-notice files-notice-err" } else { "files-notice" }>
                        <span>{msg}</span>
                        <button
                            type="button"
                            class="files-notice-close"
                            aria-label="Tutup pemberitahuan"
                            on:click=move |_| notice.set(None)
                        >"×"</button>
                    </div>
                })}
                <FileExplorer
                    project_id=project_id
                    selected_path=selected_path
                    changed_paths=changed_paths
                    refresh_tick=refresh_tick
                    watch_mode=watch_mode
                    pinned_paths=pinned_paths
                    expanded_dirs=expanded_dirs
                    on_select_file=on_select_file
                    on_context_entry=on_context_entry
                />
            </div>
            <div class="files-viewer-col">
                <FileViewer
                    tabs=tabs
                    active_key=active_key
                    auto_refresh=auto_refresh
                    on_close_tab=on_close_tab
                />
            </div>

            {move || ctx_menu.get().map(|menu| {
                let pid = project_id.get_untracked();
                let entry_open = menu.entry.clone();
                let rel_copy = menu.entry.rel_path.clone();
                let rel_pin = menu.entry.rel_path.clone();
                let is_dir = menu.entry.is_dir;
                let is_pinned = pinned_paths.with(|s| s.contains(&menu.entry.rel_path));
                let dl_href = project_file_url(pid, &menu.entry.rel_path, true, 0);
                let dl_name = menu.entry.name.clone();
                let style = format!("left: {}px; top: {}px;", menu.x, menu.y);

                let opened_at_ms = menu.opened_at_ms;
                view! {
                    <div
                        class="ctx-backdrop"
                        on:click=move |_| {
                            #[cfg(feature = "hydrate")]
                            {
                                // Abaikan synthetic click yang muncul sesaat setelah jari diangkat dari long-press.
                                if js_sys::Date::now() - opened_at_ms < 350.0 {
                                    return;
                                }
                            }
                            #[cfg(not(feature = "hydrate"))]
                            let _ = opened_at_ms;
                            ctx_menu.set(None);
                        }
                        on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                            ev.prevent_default();
                            ctx_menu.set(None);
                        }
                    >
                        <div
                            class="ctx-menu"
                            role="menu"
                            style=style
                            on:click=move |ev| ev.stop_propagation()
                        >
                            <div class="ctx-menu-head mono" title=menu.entry.rel_path.clone()>
                                {menu.entry.name.clone()}
                            </div>
                            <button
                                type="button"
                                role="menuitem"
                                class="ctx-menu-item"
                                on:click=move |_| {
                                    ctx_menu.set(None);
                                    if is_dir {
                                        expanded_dirs.update(|set| {
                                            if !set.remove(&entry_open.rel_path) {
                                                set.insert(entry_open.rel_path.clone());
                                            }
                                        });
                                    } else {
                                        selected_path.set(Some(entry_open.rel_path.clone()));
                                        on_select_file.run(entry_open.clone());
                                    }
                                }
                            >
                                {if is_dir { "Buka / Tutup Folder" } else { "Buka" }}
                            </button>

                            {(!is_dir).then(move || view! {
                                <a
                                    href=dl_href
                                    download=dl_name
                                    role="menuitem"
                                    class="ctx-menu-item"
                                    on:click=move |_| ctx_menu.set(None)
                                >
                                    "Unduh"
                                </a>
                            })}

                            <button
                                type="button"
                                role="menuitem"
                                class="ctx-menu-item"
                                on:click=move |_| {
                                    ctx_menu.set(None);
                                    #[cfg(feature = "hydrate")]
                                    clip_ffi::copy_text(&rel_copy);
                                    notice.set(Some((false, format!("Path disalin: {rel_copy}"))));
                                }
                            >
                                "Salin path"
                            </button>

                            <div class="ctx-menu-sep"></div>

                            <button
                                type="button"
                                role="menuitem"
                                class=if is_pinned { "ctx-menu-item ctx-menu-item-danger" } else { "ctx-menu-item ctx-menu-item-accent" }
                                on:click=move |_| {
                                    ctx_menu.set(None);
                                    if is_pinned {
                                        unpin_action.dispatch((pid, rel_pin.clone()));
                                    } else {
                                        pin_action.dispatch((pid, rel_pin.clone()));
                                    }
                                }
                            >
                                {if is_pinned { "Remove from Drive" } else { "Add to Drive" }}
                            </button>
                        </div>
                    </div>
                }
            })}
        </div>
    }
    .into_any()
}

fn clamp_menu_pos(x: i32, y: i32) -> (i32, i32) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(win) = web_sys::window() {
            let vw = win
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(1024.0) as i32;
            let vh = win
                .inner_height()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(768.0) as i32;
            let menu_w = 220;
            let menu_h = 210;
            let cx = x.clamp(8, (vw - menu_w - 8).max(8));
            let cy = y.clamp(8, (vh - menu_h - 8).max(8));
            return (cx, cy);
        }
    }
    (x.max(8), y.max(8))
}
