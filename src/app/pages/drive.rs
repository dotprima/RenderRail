use std::collections::{BTreeMap, HashSet};

use leptos::prelude::*;

use crate::{
    app::{
        components::{
            file_explorer::{file_icon_label, format_short_size, FileExplorer},
            file_viewer::{project_file_url, FileViewer, ViewerTab},
            icons::IconRefresh,
            states::{AlertBanner, EmptyState, ListSkeleton},
        },
        layout::AppLayout,
    },
    protocol::{DriveItemDto, FileEntryDto},
    server_fns::drive::{list_drive_items, unpin_drive_item},
};

#[derive(Clone, PartialEq, Eq)]
enum DriveSelection {
    None,
    File,
    Folder {
        project_id: u64,
        project_dir_name: String,
        rel_path: String,
    },
    Missing(DriveItemDto),
}

#[component]
pub fn DrivePage() -> impl IntoView {
    let search_query = RwSignal::new(String::new());
    let kind_filter = RwSignal::new(String::from("ALL"));
    let refresh_tick = RwSignal::new(0u64);
    let folder_refresh_tick = RwSignal::new(0u64);
    let action_error = RwSignal::new(Option::<String>::None);

    let tabs = RwSignal::new(Vec::<ViewerTab>::new());
    let active_key = RwSignal::new(Option::<(u64, String)>::None);
    let auto_refresh = RwSignal::new(true);
    let selection = RwSignal::new(DriveSelection::None);
    let mobile_tab = RwSignal::new("list");

    let folder_selected_path = RwSignal::new(Option::<String>::None);
    let folder_changed_paths = RwSignal::new(HashSet::<String>::new());
    let folder_watch_mode = RwSignal::new(String::from("live"));

    let drive_res = Resource::new(move || refresh_tick.get(), |_| list_drive_items());

    let unpin_action = Action::new(move |id: &u64| {
        let id = *id;
        async move { unpin_drive_item(id).await }
    });

    Effect::new(move |_| {
        if let Some(res) = unpin_action.value().get() {
            match res {
                Ok(()) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    // Item Drive yang sedang tampil setelah filter pencarian dan tipe.
    let visible_items = Memo::new(move |_| {
        let q = search_query.get().trim().to_ascii_lowercase();
        let filter = kind_filter.get();
        let Some(Ok(items)) = drive_res.get() else {
            return Vec::<DriveItemDto>::new();
        };
        items
            .into_iter()
            .filter(|item| {
                let kind_ok = match filter.as_str() {
                    "FILE" => !item.is_dir && !item.missing,
                    "FOLDER" => item.is_dir && !item.missing,
                    "MISSING" => item.missing,
                    _ => true,
                };
                if !kind_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                item.name.to_ascii_lowercase().contains(&q)
                    || item.rel_path.to_ascii_lowercase().contains(&q)
                    || item.project_name.to_ascii_lowercase().contains(&q)
                    || item.project_dir_name.to_ascii_lowercase().contains(&q)
                    || item
                        .label
                        .as_deref()
                        .map(|l| l.to_ascii_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .collect()
    });

    // Daftar project_id unik yang pin-nya sedang tampil di layar.
    let visible_project_ids = Memo::new(move |_| {
        let mut ids: Vec<u64> = visible_items
            .get()
            .into_iter()
            .map(|i| i.project_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    });

    // Berlangganan watcher WS HANYA untuk project yang pin-nya sedang tampil di layar.
    #[cfg(feature = "hydrate")]
    {
        use std::{cell::RefCell, collections::HashMap, rc::Rc};

        use wasm_bindgen::{closure::Closure, JsCast};
        use web_sys::{MessageEvent, WebSocket};

        use crate::protocol::FileWatchServerMsg;

        struct WatchedSocket {
            ws: WebSocket,
            _cb: Closure<dyn FnMut(MessageEvent)>,
        }

        let sockets: StoredValue<Rc<RefCell<HashMap<u64, WatchedSocket>>>, LocalStorage> =
            StoredValue::new_local(Rc::new(RefCell::new(HashMap::new())));

        Effect::new(move |_| {
            let wanted: HashSet<u64> = visible_project_ids.get().into_iter().collect();
            let Some(win) = web_sys::window() else {
                return;
            };
            let loc = win.location();
            let proto = loc.protocol().unwrap_or_else(|_| "http:".into());
            let host = loc.host().unwrap_or_default();
            let ws_proto = if proto == "https:" { "wss:" } else { "ws:" };

            sockets.with_value(|map_rc| {
                let mut map = map_rc.borrow_mut();

                // Tutup koneksi untuk project yang tidak lagi tampil di layar.
                let stale_ids: Vec<u64> = map
                    .keys()
                    .copied()
                    .filter(|pid| !wanted.contains(pid))
                    .collect();
                for pid in stale_ids {
                    if let Some(entry) = map.remove(&pid) {
                        entry.ws.set_onmessage(None);
                        let _ = entry.ws.close();
                    }
                }

                // Buka koneksi baru untuk project yang baru tampil.
                for pid in wanted {
                    if map.contains_key(&pid) {
                        continue;
                    }
                    let url = format!("{ws_proto}//{host}/ws/projects/{pid}/files");
                    let Ok(ws) = WebSocket::new(&url) else {
                        continue;
                    };
                    let cb = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
                        let Some(txt) = ev.data().as_string() else {
                            return;
                        };
                        let Ok(parsed) = serde_json::from_str::<FileWatchServerMsg>(&txt) else {
                            return;
                        };
                        match parsed {
                            FileWatchServerMsg::Ready { mode } => {
                                folder_watch_mode.set(mode);
                            }
                            FileWatchServerMsg::Event { event } => {
                                refresh_tick.update(|v| *v += 1);
                                folder_refresh_tick.update(|v| *v += 1);
                                if event.kind == "created"
                                    || event.kind == "modified"
                                    || event.kind == "renamed"
                                {
                                    folder_changed_paths.update(|set| {
                                        set.insert(event.rel_path.clone());
                                    });
                                }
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
                                folder_refresh_tick.update(|v| *v += 1);
                            }
                            FileWatchServerMsg::Pong => {}
                        }
                    });
                    ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
                    map.insert(pid, WatchedSocket { ws, _cb: cb });
                }
            });
        });

        on_cleanup(move || {
            sockets.with_value(|map_rc| {
                let mut map = map_rc.borrow_mut();
                for (_, entry) in map.drain() {
                    entry.ws.set_onmessage(None);
                    let _ = entry.ws.close();
                }
            });
        });
    }

    let add_or_activate_tab = Callback::new(move |(pid, entry): (u64, FileEntryDto)| {
        let key = (pid, entry.rel_path.clone());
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
        mobile_tab.set("preview");
    });

    let open_file_entry = Callback::new(move |(pid, entry): (u64, FileEntryDto)| {
        add_or_activate_tab.run((pid, entry));
        selection.set(DriveSelection::File);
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

    let grouped_projects = Memo::new(move |_| {
        let mut groups: BTreeMap<u64, (String, String, Vec<DriveItemDto>)> = BTreeMap::new();
        for item in visible_items.get() {
            groups
                .entry(item.project_id)
                .or_insert_with(|| {
                    (
                        item.project_name.clone(),
                        item.project_dir_name.clone(),
                        Vec::new(),
                    )
                })
                .2
                .push(item);
        }
        // Urutkan project terbaru di atas.
        groups.into_iter().rev().collect::<Vec<_>>()
    });

    view! {
        <AppLayout page_title="Drive" full_bleed=true>
            <div class="drive-shell">
                <div class="drive-header card">
                    <div class="drive-header-top">
                        <div>
                            <h1 class="detail-title">"Drive"</h1>
                            <p class="muted drive-subtitle">
                                "Referensi langsung file & folder project (tanpa menyalin file). Perubahan di disk tampil live."
                            </p>
                        </div>
                        <div class="drive-header-meta">
                            <span class="badge badge-kind tabular">
                                {move || format!("{} project dipantau", visible_project_ids.with(Vec::len))}
                            </span>
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| refresh_tick.update(|v| *v += 1)
                            >
                                <IconRefresh/>
                                <span>"Muat ulang"</span>
                            </button>
                        </div>
                    </div>

                    <div class="drive-controls">
                        <input
                            type="search"
                            class="input input-sm drive-search"
                            placeholder="Cari nama file, path, atau project..."
                            prop:value=move || search_query.get()
                            on:input=move |ev| search_query.set(event_target_value(&ev))
                        />
                        <div class="drive-filter-chips">
                            {[("ALL", "Semua"), ("FILE", "File"), ("FOLDER", "Folder"), ("MISSING", "Hilang")]
                                .into_iter()
                                .map(|(key, label)| {
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if kind_filter.get() == key { "chip chip-active" } else { "chip" }
                                            on:click=move |_| kind_filter.set(key.to_string())
                                        >
                                            {label}
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </div>
                </div>

                {move || action_error.get().map(|msg| view! {
                    <AlertBanner message=msg variant="error"/>
                })}

                <div class="mobile-seg-tabs drive-mobile-tabs" role="tablist" aria-label="Panel Drive">
                    <button
                        type="button"
                        role="tab"
                        class=move || if mobile_tab.get() == "list" { "seg-tab seg-tab-active" } else { "seg-tab" }
                        on:click=move |_| mobile_tab.set("list")
                    >"Daftar Pin"</button>
                    <button
                        type="button"
                        role="tab"
                        class=move || if mobile_tab.get() == "preview" { "seg-tab seg-tab-active" } else { "seg-tab" }
                        on:click=move |_| mobile_tab.set("preview")
                    >"Preview"</button>
                </div>

                <div class="drive-grid">
                    <div class=move || {
                        if mobile_tab.get() != "list" {
                            "drive-list-col card mobile-pane-hidden"
                        } else {
                            "drive-list-col card"
                        }
                    }>
                        <Suspense fallback=|| view! { <div class="drive-pad"><ListSkeleton rows=4/></div> }>
                            {move || match drive_res.get() {
                                Some(Err(err)) => view! {
                                    <div class="drive-pad">
                                        <AlertBanner message=clean_error(&err) variant="error"/>
                                    </div>
                                }.into_any(),
                                Some(Ok(all)) if all.is_empty() => view! {
                                    <div class="drive-pad">
                                        <EmptyState
                                            title="Drive masih kosong"
                                            description="Klik kanan (atau tekan lama di HP) pada file atau folder di panel Files halaman sesi, lalu pilih 'Add to Drive'."
                                        />
                                    </div>
                                }.into_any(),
                                Some(Ok(_)) => {
                                    let groups = grouped_projects.get();
                                    if groups.is_empty() {
                                        view! {
                                            <div class="drive-pad">
                                                <EmptyState
                                                    title="Tidak ada pin yang cocok"
                                                    description="Ubah kata kunci pencarian atau filter tipe untuk melihat item lainnya."
                                                />
                                            </div>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <div class="drive-groups">
                                                {groups.into_iter().map(|(_pid, (pname, pdir, items))| {
                                                    let title = if pname == pdir {
                                                        pdir.clone()
                                                    } else {
                                                        format!("{pname} ({pdir})")
                                                    };
                                                    let count = items.len();
                                                    view! {
                                                        <section class="drive-group">
                                                            <div class="drive-group-head">
                                                                <span class="drive-group-title">{title}</span>
                                                                <span class="badge badge-kind tabular">{count}</span>
                                                            </div>
                                                            <div class="drive-item-list">
                                                                {items.into_iter().map(|item| {
                                                                    render_drive_item(
                                                                        item,
                                                                        selection,
                                                                        mobile_tab,
                                                                        open_file_entry,
                                                                        unpin_action,
                                                                    )
                                                                }).collect_view()}
                                                            </div>
                                                        </section>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        }.into_any()
                                    }
                                }
                                None => view! { <div class="drive-pad"><ListSkeleton rows=4/></div> }.into_any(),
                            }}
                        </Suspense>
                    </div>

                    <div class=move || {
                        if mobile_tab.get() != "preview" {
                            "drive-preview-col card mobile-pane-hidden"
                        } else {
                            "drive-preview-col card"
                        }
                    }>
                        {move || match selection.get() {
                            DriveSelection::Missing(item) => {
                                let item_id = item.id;
                                view! {
                                    <div class="viewer-empty-wrap">
                                        <div class="card binary-info-card">
                                            <span class="badge badge-danger">"tidak ditemukan"</span>
                                            <div class="binary-info-title mono">{item.rel_path}</div>
                                            <p class="muted">
                                                "File atau folder ini tidak ditemukan di disk (mungkin dihapus atau dipindahkan). Pin tidak dihapus otomatis; jika file dibuat ulang dengan nama yang sama, pin akan aktif kembali."
                                            </p>
                                            <button
                                                type="button"
                                                class="btn btn-danger btn-sm"
                                                disabled=move || unpin_action.pending().get()
                                                on:click=move |_| {
                                                    selection.set(DriveSelection::None);
                                                    unpin_action.dispatch(item_id);
                                                }
                                            >
                                                "Hapus Pin"
                                            </button>
                                        </div>
                                    </div>
                                }.into_any()
                            }
                            DriveSelection::Folder {
                                project_id,
                                project_dir_name,
                                rel_path,
                            } => {
                                let pid_sig = Signal::derive(move || project_id);
                                let on_sel_sub = Callback::new(move |entry: FileEntryDto| {
                                    add_or_activate_tab.run((project_id, entry));
                                });
                                view! {
                                    <div class="drive-folder-split">
                                        <div class="drive-folder-tree">
                                            <div class="drive-folder-banner">
                                                <span class="badge badge-project">{project_dir_name}</span>
                                                <span class="mono drive-folder-root" title=rel_path.clone()>{rel_path.clone()}</span>
                                            </div>
                                            <FileExplorer
                                                project_id=pid_sig
                                                root_dir=rel_path
                                                selected_path=folder_selected_path
                                                changed_paths=folder_changed_paths
                                                refresh_tick=folder_refresh_tick
                                                watch_mode=folder_watch_mode
                                                on_select_file=on_sel_sub
                                            />
                                        </div>
                                        <div class="drive-folder-viewer">
                                            <FileViewer
                                                tabs=tabs
                                                active_key=active_key
                                                auto_refresh=auto_refresh
                                                on_close_tab=on_close_tab
                                            />
                                        </div>
                                    </div>
                                }.into_any()
                            }
                            DriveSelection::File | DriveSelection::None => view! {
                                <FileViewer
                                    tabs=tabs
                                    active_key=active_key
                                    auto_refresh=auto_refresh
                                    on_close_tab=on_close_tab
                                />
                            }.into_any(),
                        }}
                    </div>
                </div>
            </div>
        </AppLayout>
    }
}

fn render_drive_item(
    item: DriveItemDto,
    selection: RwSignal<DriveSelection>,
    mobile_tab: RwSignal<&'static str>,
    open_file_entry: Callback<(u64, FileEntryDto)>,
    unpin_action: Action<u64, Result<(), ServerFnError>>,
) -> impl IntoView {
    let id = item.id;
    let is_missing = item.missing;
    let is_dir = item.is_dir;
    let kind_tag = file_icon_label(&item.viewer_kind, &item.ext);
    let display_name = item.label.clone().unwrap_or_else(|| item.name.clone());
    let dl_href = project_file_url(item.project_id, &item.rel_path, true, 0);
    let dl_name = item.name.clone();
    let meta_text = if is_missing {
        "tidak ditemukan di disk".to_string()
    } else if is_dir {
        item.modified_at
            .as_deref()
            .map(|m| format!("Folder · {m} UTC"))
            .unwrap_or_else(|| "Folder".to_string())
    } else {
        match item.modified_at.as_deref() {
            Some(m) => format!("{} · {} UTC", format_short_size(item.size_bytes), m),
            None => format_short_size(item.size_bytes),
        }
    };

    let item_for_click = item.clone();

    view! {
        <div class=if is_missing { "drive-item drive-item-missing" } else { "drive-item" }>
            <button
                type="button"
                class="drive-item-main"
                on:click=move |_| {
                    if item_for_click.missing {
                        selection.set(DriveSelection::Missing(item_for_click.clone()));
                        mobile_tab.set("preview");
                    } else if item_for_click.is_dir {
                        selection.set(DriveSelection::Folder {
                            project_id: item_for_click.project_id,
                            project_dir_name: item_for_click.project_dir_name.clone(),
                            rel_path: item_for_click.rel_path.clone(),
                        });
                        mobile_tab.set("preview");
                    } else {
                        let entry = FileEntryDto {
                            name: item_for_click.name.clone(),
                            rel_path: item_for_click.rel_path.clone(),
                            is_dir: false,
                            size_bytes: item_for_click.size_bytes,
                            modified_at: item_for_click.modified_at.clone(),
                            viewer_kind: item_for_click.viewer_kind.clone(),
                            ext: item_for_click.ext.clone(),
                        };
                        open_file_entry.run((item_for_click.project_id, entry));
                    }
                }
            >
                <span class=format!("file-kind-tag file-kind-{}", item.viewer_kind)>{kind_tag}</span>
                <div class="drive-item-text">
                    <div class="drive-item-title-row">
                        <span class="drive-item-name">{display_name}</span>
                        {is_missing.then(|| view! {
                            <span class="badge badge-danger">"tidak ditemukan"</span>
                        })}
                    </div>
                    <div class="drive-item-path mono">{item.rel_path.clone()}</div>
                    <div class="drive-item-meta muted tabular">{meta_text}</div>
                </div>
            </button>

            <div class="drive-item-actions">
                {(!is_missing && !is_dir).then(move || view! {
                    <a href=dl_href download=dl_name class="btn btn-sm">"Unduh"</a>
                })}
                <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled=move || unpin_action.pending().get()
                    on:click=move |_| { unpin_action.dispatch(id); }
                >
                    "Hapus Pin"
                </button>
            </div>
        </div>
    }
}

fn clean_error(err: &ServerFnError) -> String {
    let msg = err.to_string();
    msg.strip_prefix("error running server function: ")
        .unwrap_or(&msg)
        .to_string()
}
