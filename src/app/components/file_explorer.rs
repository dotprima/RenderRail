use std::collections::HashSet;

use leptos::prelude::*;

use crate::{
    app::components::icons::IconRefresh,
    protocol::FileEntryDto,
    server_fns::files::list_project_files,
};

#[component]
pub fn FileExplorer(
    #[prop(into)] project_id: Signal<u64>,
    #[prop(optional, into)] root_dir: Option<String>,
    selected_path: RwSignal<Option<String>>,
    changed_paths: RwSignal<HashSet<String>>,
    refresh_tick: RwSignal<u64>,
    watch_mode: RwSignal<String>,
    on_select_file: Callback<FileEntryDto>,
    #[prop(optional)] on_context_entry: Option<Callback<(FileEntryDto, i32, i32)>>,
) -> impl IntoView {
    let base_dir = root_dir.unwrap_or_default();
    let base_dir_for_header = base_dir.clone();

    view! {
        <div class="file-explorer">
            <div class="file-explorer-head">
                <div class="file-explorer-title-group">
                    <span class="file-explorer-title">
                        {if base_dir_for_header.is_empty() {
                            "Files".to_string()
                        } else {
                            base_dir_for_header
                        }}
                    </span>
                    <span class="badge badge-kind">{move || watch_mode.get()}</span>
                </div>
                <button
                    type="button"
                    class="icon-btn icon-btn-sm"
                    title="Muat ulang daftar file"
                    aria-label="Muat ulang daftar file"
                    on:click=move |_| refresh_tick.update(|v| *v += 1)
                >
                    <IconRefresh/>
                </button>
            </div>

            <div class="file-tree-scroll" role="tree" aria-label="Daftar file project">
                <DirNode
                    project_id=project_id
                    rel_dir=base_dir
                    depth=0
                    selected_path=selected_path
                    changed_paths=changed_paths
                    refresh_tick=refresh_tick
                    on_select_file=on_select_file
                    on_context_entry=on_context_entry
                />
            </div>
        </div>
    }
}

#[component]
fn DirNode(
    project_id: Signal<u64>,
    rel_dir: String,
    depth: usize,
    selected_path: RwSignal<Option<String>>,
    changed_paths: RwSignal<HashSet<String>>,
    refresh_tick: RwSignal<u64>,
    on_select_file: Callback<FileEntryDto>,
    on_context_entry: Option<Callback<(FileEntryDto, i32, i32)>>,
) -> impl IntoView {
    let dir_key = StoredValue::new(rel_dir.clone());
    let expanded_dirs = RwSignal::new(HashSet::<String>::new());

    let entries_res = Resource::new(
        move || (project_id.get(), refresh_tick.get()),
        move |(pid, _)| {
            let d = dir_key.get_value();
            async move {
                let opt = if d.is_empty() { None } else { Some(d) };
                list_project_files(pid, opt).await
            }
        },
    );

    view! {
        <Suspense fallback=move || view! {
            <div class="file-tree-msg muted" style=format!("padding-left: {}px", 12 + depth * 14)>
                "Memuat..."
            </div>
        }>
            {move || match entries_res.get() {
                Some(Ok(list)) if list.entries.is_empty() && depth == 0 => view! {
                    <div class="file-tree-msg muted">"Folder project masih kosong."</div>
                }.into_any(),
                Some(Ok(list)) if list.entries.is_empty() => view! {
                    <div class="file-tree-msg muted" style=format!("padding-left: {}px", 12 + depth * 14)>
                        "(kosong)"
                    </div>
                }.into_any(),
                Some(Ok(list)) => {
                    let truncated = list.truncated;
                    view! {
                        <div class="file-tree-group">
                            {list.entries.into_iter().map(|entry| {
                                render_entry_row(
                                    entry,
                                    project_id,
                                    depth,
                                    expanded_dirs,
                                    selected_path,
                                    changed_paths,
                                    refresh_tick,
                                    on_select_file,
                                    on_context_entry,
                                )
                            }).collect_view()}
                            {truncated.then(|| view! {
                                <div class="file-tree-msg muted">"Sebagian entri disembunyikan (batas maks. direktori)."</div>
                            })}
                        </div>
                    }.into_any()
                }
                Some(Err(err)) => view! {
                    <div class="file-tree-msg alert-error">{err.to_string()}</div>
                }.into_any(),
                None => ().into_any(),
            }}
        </Suspense>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_entry_row(
    entry: FileEntryDto,
    project_id: Signal<u64>,
    depth: usize,
    expanded_dirs: RwSignal<HashSet<String>>,
    selected_path: RwSignal<Option<String>>,
    changed_paths: RwSignal<HashSet<String>>,
    refresh_tick: RwSignal<u64>,
    on_select_file: Callback<FileEntryDto>,
    on_context_entry: Option<Callback<(FileEntryDto, i32, i32)>>,
) -> impl IntoView {
    let is_dir = entry.is_dir;
    let rel = entry.rel_path.clone();
    let rel_for_select = rel.clone();
    let rel_for_changed = rel.clone();
    let rel_for_expand_caret = rel.clone();
    let rel_for_expand_child = rel.clone();
    let rel_for_child = rel.clone();
    let rel_for_toggle = rel.clone();
    let entry_for_click = entry.clone();
    let entry_for_ctx = entry.clone();

    let indent_px = 10 + depth * 14;
    let kind_tag = file_icon_label(&entry.viewer_kind, &entry.ext);
    let size_label = if is_dir {
        String::new()
    } else {
        format_short_size(entry.size_bytes)
    };
    let title_attr = match &entry.modified_at {
        Some(m) => format!("{} · {} UTC", entry.rel_path, m),
        None => entry.rel_path.clone(),
    };

    view! {
        <div class="file-tree-node">
            <button
                type="button"
                role="treeitem"
                class=move || {
                    let mut cls = String::from("file-row");
                    if selected_path.with(|s| s.as_deref() == Some(rel_for_select.as_str())) {
                        cls.push_str(" file-row-selected");
                    }
                    if changed_paths.with(|s| s.contains(&rel_for_changed)) {
                        cls.push_str(" file-row-changed");
                    }
                    cls
                }
                style=format!("padding-left: {indent_px}px")
                title=title_attr
                on:click=move |_| {
                    if is_dir {
                        expanded_dirs.update(|set| {
                            if !set.remove(&rel_for_toggle) {
                                set.insert(rel_for_toggle.clone());
                            }
                        });
                    } else {
                        selected_path.set(Some(entry_for_click.rel_path.clone()));
                        on_select_file.run(entry_for_click.clone());
                    }
                }
                on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                    if let Some(cb) = on_context_entry {
                        ev.prevent_default();
                        cb.run((entry_for_ctx.clone(), ev.client_x(), ev.client_y()));
                    }
                }
            >
                <span class="file-row-caret">
                    {move || if is_dir {
                        if expanded_dirs.with(|s| s.contains(&rel_for_expand_caret)) { "▾" } else { "▸" }
                    } else {
                        ""
                    }}
                </span>
                <span class=format!("file-kind-tag file-kind-{}", entry.viewer_kind)>{kind_tag}</span>
                <span class="file-row-name">{entry.name.clone()}</span>
                {(!size_label.is_empty()).then(|| view! {
                    <span class="file-row-size tabular">{size_label}</span>
                })}
            </button>

            <Show when=move || is_dir && expanded_dirs.with(|s| s.contains(&rel_for_expand_child))>
                <DirNode
                    project_id=project_id
                    rel_dir=rel_for_child.clone()
                    depth=depth + 1
                    selected_path=selected_path
                    changed_paths=changed_paths
                    refresh_tick=refresh_tick
                    on_select_file=on_select_file
                    on_context_entry=on_context_entry
                />
            </Show>
        </div>
    }
}

fn file_icon_label(viewer_kind: &str, ext: &str) -> &'static str {
    match viewer_kind {
        "dir" => "DIR",
        "image" => "IMG",
        "video" => "VID",
        "markdown" => "MD",
        "pdf" => "PDF",
        "docx" => "DOC",
        "code" => match ext {
            "rs" => "RS",
            "py" => "PY",
            "ts" | "tsx" => "TS",
            "js" | "jsx" | "mjs" => "JS",
            "json" => "JSON",
            "toml" => "TOML",
            "yaml" | "yml" => "YML",
            "html" | "htm" => "HTML",
            "css" => "CSS",
            "sh" | "bash" => "SH",
            "sql" => "SQL",
            "log" => "LOG",
            _ => "TXT",
        },
        _ => "BIN",
    }
}

pub fn format_short_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1}G", b / GB)
    } else if b >= MB {
        format!("{:.1}M", b / MB)
    } else if b >= KB {
        format!("{:.0}K", b / KB)
    } else {
        format!("{bytes}B")
    }
}
