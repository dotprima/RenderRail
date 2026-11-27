use leptos::prelude::*;

use crate::{
    app::components::{file_explorer::format_short_size, states::EmptyState},
    protocol::FileEntryDto,
    server_fns::files::read_project_text_file,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerTab {
    pub project_id: u64,
    pub entry: FileEntryDto,
    pub revision: u64,
}

#[cfg(feature = "hydrate")]
mod viewer_ffi {
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlElement;

    #[wasm_bindgen]
    extern "C" {
        pub type CodeHandle;

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = mountCode, catch)]
        pub fn mount_code(el: &HtmlElement, content: &str, ext: &str) -> Result<CodeHandle, JsValue>;

        #[wasm_bindgen(method, js_name = setContent)]
        pub fn set_content(this: &CodeHandle, content: &str);

        #[wasm_bindgen(method)]
        pub fn destroy(this: &CodeHandle);

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = renderMarkdown)]
        pub fn render_markdown(el: &HtmlElement, content: &str);

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = renderPdf)]
        pub fn render_pdf(
            canvas: &HtmlElement,
            url: &str,
            page: u32,
            scale: f64,
            on_result: &js_sys::Function,
        ) -> JsValue;

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = renderDocx)]
        pub fn render_docx(iframe: &HtmlElement, url: &str, on_done: &js_sys::Function);

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = copyText)]
        pub fn copy_text(text: &str);
    }
}

pub fn project_file_url(project_id: u64, rel_path: &str, download: bool, rev: u64) -> String {
    let encoded: String = rel_path
        .split('/')
        .map(encode_uri_segment)
        .collect::<Vec<_>>()
        .join("/");
    if download {
        format!("/api/projects/{project_id}/files/{encoded}?download=1")
    } else {
        format!("/api/projects/{project_id}/files/{encoded}?v={rev}")
    }
}

fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[component]
pub fn FileViewer(
    tabs: RwSignal<Vec<ViewerTab>>,
    active_key: RwSignal<Option<(u64, String)>>,
    auto_refresh: RwSignal<bool>,
    on_close_tab: Callback<(u64, String)>,
) -> impl IntoView {
    let copied = RwSignal::new(false);

    let active_tab = Memo::new(move |_| {
        let key = active_key.get()?;
        tabs.with(|list| {
            list.iter()
                .find(|t| t.project_id == key.0 && t.entry.rel_path == key.1)
                .cloned()
        })
    });

    view! {
        <div class="file-viewer">
            <Show when=move || tabs.with(|l| !l.is_empty())>
                <div class="viewer-tabbar" role="tablist">
                    <For
                        each=move || tabs.get()
                        key=|t| (t.project_id, t.entry.rel_path.clone())
                        children=move |tab| {
                            let pid = tab.project_id;
                            let path = tab.entry.rel_path.clone();
                            let path_sel = path.clone();
                            let path_close = path.clone();
                            let path_active = path.clone();
                            let label = tab.entry.name.clone();
                            view! {
                                <div
                                    class=move || {
                                        if active_key.get() == Some((pid, path_active.clone())) {
                                            "viewer-tab viewer-tab-active"
                                        } else {
                                            "viewer-tab"
                                        }
                                    }
                                >
                                    <button
                                        type="button"
                                        role="tab"
                                        class="viewer-tab-btn"
                                        title=path.clone()
                                        on:click=move |_| {
                                            copied.set(false);
                                            active_key.set(Some((pid, path_sel.clone())));
                                        }
                                    >
                                        <span>{label}</span>
                                    </button>
                                    <button
                                        type="button"
                                        class="viewer-tab-close"
                                        aria-label="Tutup tab"
                                        on:click=move |_| on_close_tab.run((pid, path_close.clone()))
                                    >
                                        "×"
                                    </button>
                                </div>
                            }
                        }
                    />
                </div>
            </Show>

            {move || match active_tab.get() {
                None => view! {
                    <div class="viewer-empty-wrap">
                        <EmptyState
                            title="Pilih file untuk melihat isi"
                            description="Klik file di panel Files untuk membuka preview gambar, video, kode, Markdown, PDF, atau Word (.docx)."
                        />
                    </div>
                }.into_any(),
                Some(tab) => {
                    let pid = tab.project_id;
                    let rel_path = tab.entry.rel_path.clone();
                    let rel_for_copy = rel_path.clone();
                    let dl_href = project_file_url(pid, &rel_path, true, tab.revision);
                    let raw_url = project_file_url(pid, &rel_path, false, tab.revision);
                    let kind = tab.entry.viewer_kind.clone();
                    let ext = tab.entry.ext.clone();
                    let size_bytes = tab.entry.size_bytes;
                    let name = tab.entry.name.clone();
                    let rev = tab.revision;

                    view! {
                        <div class="viewer-active-pane">
                            <div class="viewer-toolbar">
                                <span class="viewer-path mono" title=rel_path.clone()>{rel_path.clone()}</span>
                                <div class="viewer-toolbar-actions">
                                    <label class="viewer-toggle">
                                        <input
                                            type="checkbox"
                                            prop:checked=move || auto_refresh.get()
                                            on:change=move |ev| auto_refresh.set(event_target_checked(&ev))
                                        />
                                        <span>"Auto-refresh"</span>
                                    </label>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| {
                                            #[cfg(feature = "hydrate")]
                                            viewer_ffi::copy_text(&rel_for_copy);
                                            #[cfg(not(feature = "hydrate"))]
                                            let _ = &rel_for_copy;
                                            copied.set(true);
                                        }
                                    >
                                        {move || if copied.get() { "Tersalin" } else { "Salin path" }}
                                    </button>
                                    <a href=dl_href.clone() class="btn btn-sm" download=name.clone()>
                                        "Unduh"
                                    </a>
                                </div>
                            </div>

                            <div class="viewer-body">
                                {match kind.as_str() {
                                    "image" => view! {
                                        <ImageViewer url=raw_url name=name/>
                                    }.into_any(),
                                    "video" => view! {
                                        <VideoViewer url=raw_url download_url=dl_href/>
                                    }.into_any(),
                                    "code" | "markdown" => view! {
                                        <CodeAndMarkdownViewer
                                            project_id=pid
                                            rel_path=rel_path
                                            ext=ext
                                            is_markdown=kind == "markdown"
                                            revision=rev
                                            download_url=dl_href
                                        />
                                    }.into_any(),
                                    "pdf" => view! {
                                        <PdfViewer url=raw_url/>
                                    }.into_any(),
                                    "docx" => view! {
                                        <DocxViewer url=raw_url/>
                                    }.into_any(),
                                    _ => view! {
                                        <BinaryInfoViewer
                                            name=name
                                            ext=ext
                                            size_bytes=size_bytes
                                            download_url=dl_href
                                        />
                                    }.into_any(),
                                }}
                            </div>
                        </div>
                    }.into_any()
                }
            }}
        </div>
    }
}

#[component]
fn ImageViewer(url: String, name: String) -> impl IntoView {
    let zoom_pct = RwSignal::new(0u32); // 0 = fit

    view! {
        <div class="viewer-subbar">
            <button type="button" class="btn btn-sm" on:click=move |_| zoom_pct.set(0)>"Fit"</button>
            <button type="button" class="btn btn-sm" on:click=move |_| zoom_pct.set(100)>"100%"</button>
            <button
                type="button"
                class="btn btn-sm"
                on:click=move |_| zoom_pct.update(|z| *z = if *z == 0 { 75 } else { (*z).saturating_sub(25).max(25) })
            >"-"</button>
            <button
                type="button"
                class="btn btn-sm"
                on:click=move |_| zoom_pct.update(|z| *z = if *z == 0 { 125 } else { (*z + 25).min(400) })
            >"+"</button>
            <span class="muted tabular">
                {move || if zoom_pct.get() == 0 { "Fit".to_string() } else { format!("{}%", zoom_pct.get()) }}
            </span>
        </div>
        <div class="viewer-media-stage">
            <img
                src=url
                alt=name
                class=move || if zoom_pct.get() == 0 { "viewer-img viewer-img-fit" } else { "viewer-img" }
                style=move || {
                    let z = zoom_pct.get();
                    if z == 0 {
                        String::new()
                    } else {
                        format!("width: {z}%; max-width: none;")
                    }
                }
            />
        </div>
    }
}

#[component]
fn VideoViewer(url: String, download_url: String) -> impl IntoView {
    let media_err = RwSignal::new(false);

    view! {
        <div class="viewer-media-stage viewer-video-stage">
            <video
                class="viewer-video"
                controls=true
                preload="metadata"
                src=url
                on:error=move |_| media_err.set(true)
            >
                "Browser tidak mendukung pemutaran video ini."
            </video>
            <Show when=move || media_err.get()>
                <div class="alert alert-warning viewer-video-fallback">
                    <span>"Codec video ini mungkin tidak didukung oleh browser. "</span>
                    <a href=download_url.clone() download>"Unduh file video"</a>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn CodeAndMarkdownViewer(
    project_id: u64,
    rel_path: String,
    ext: String,
    is_markdown: bool,
    revision: u64,
    download_url: String,
) -> impl IntoView {
    let md_preview_mode = RwSignal::new(is_markdown);
    let code_host_ref = NodeRef::<leptos::html::Div>::new();
    let md_host_ref = NodeRef::<leptos::html::Div>::new();

    let path_sv = StoredValue::new(rel_path);
    let ext_sv = StoredValue::new(ext);
    let text_res = Resource::new(
        move || (project_id, revision),
        move |(pid, _)| {
            let p = path_sv.get_value();
            async move { read_project_text_file(pid, p).await }
        },
    );

    #[cfg(feature = "hydrate")]
    {
        use std::{cell::RefCell, rc::Rc};
        use wasm_bindgen::JsCast;

        let handle_slot: StoredValue<Rc<RefCell<Option<viewer_ffi::CodeHandle>>>, LocalStorage> =
            StoredValue::new_local(Rc::new(RefCell::new(None)));

        Effect::new(move |_| {
            let preview_on = is_markdown && md_preview_mode.get();
            let Some(Ok(data)) = text_res.get() else {
                return;
            };
            if data.too_large || data.is_binary {
                return;
            }
            let Some(content) = data.content else {
                return;
            };

            if preview_on {
                handle_slot.with_value(|slot| {
                    if let Some(h) = slot.borrow_mut().take() {
                        h.destroy();
                    }
                });
                if let Some(el) = md_host_ref.get() {
                    viewer_ffi::render_markdown(el.unchecked_ref(), &content);
                }
            } else if let Some(el) = code_host_ref.get() {
                handle_slot.with_value(|slot| {
                    let mut guard = slot.borrow_mut();
                    if let Some(existing) = guard.as_ref() {
                        existing.set_content(&content);
                    } else if let Ok(h) =
                        viewer_ffi::mount_code(el.unchecked_ref(), &content, &ext_sv.get_value())
                    {
                        *guard = Some(h);
                    }
                });
            }
        });

        on_cleanup(move || {
            handle_slot.with_value(|slot| {
                if let Some(h) = slot.borrow_mut().take() {
                    h.destroy();
                }
            });
        });
    }

    #[cfg(not(feature = "hydrate"))]
    let _ = &ext_sv;

    view! {
        {is_markdown.then(move || view! {
            <div class="viewer-subbar">
                <button
                    type="button"
                    class=move || if !md_preview_mode.get() { "chip chip-active" } else { "chip" }
                    on:click=move |_| md_preview_mode.set(false)
                >"Kode"</button>
                <button
                    type="button"
                    class=move || if md_preview_mode.get() { "chip chip-active" } else { "chip" }
                    on:click=move |_| md_preview_mode.set(true)
                >"Preview"</button>
            </div>
        })}

        <Suspense fallback=|| view! { <div class="viewer-empty-wrap muted">"Memuat isi file..."</div> }>
            {move || match text_res.get() {
                Some(Ok(data)) if data.too_large => view! {
                    <div class="viewer-empty-wrap">
                        <div class="card binary-info-card">
                            <p class="binary-info-title">"File terlalu besar untuk preview"</p>
                            <p class="muted tabular">
                                {format!(
                                    "Ukuran {} (batas preview teks {}).",
                                    format_short_size(data.size_bytes),
                                    format_short_size(data.max_bytes)
                                )}
                            </p>
                            <a href=download_url.clone() class="btn btn-primary btn-sm" download>"Unduh File"</a>
                        </div>
                    </div>
                }.into_any(),
                Some(Ok(data)) if data.is_binary => view! {
                    <div class="viewer-empty-wrap">
                        <div class="card binary-info-card">
                            <p class="binary-info-title">"File terdeteksi sebagai biner"</p>
                            <p class="muted tabular">{format!("Ukuran {}", format_short_size(data.size_bytes))}</p>
                            <a href=download_url.clone() class="btn btn-primary btn-sm" download>"Unduh File"</a>
                        </div>
                    </div>
                }.into_any(),
                Some(Ok(_)) => view! {
                    <div class="viewer-code-container">
                        <div
                            class=move || if is_markdown && md_preview_mode.get() { "cm-host hidden" } else { "cm-host" }
                            node_ref=code_host_ref
                        ></div>
                        <div
                            class=move || if is_markdown && md_preview_mode.get() { "md-preview" } else { "md-preview hidden" }
                            node_ref=md_host_ref
                        ></div>
                    </div>
                }.into_any(),
                Some(Err(err)) => view! {
                    <div class="viewer-empty-wrap">
                        <div class="alert alert-error">{err.to_string()}</div>
                    </div>
                }.into_any(),
                None => ().into_any(),
            }}
        </Suspense>
    }
}

#[component]
fn PdfViewer(url: String) -> impl IntoView {
    let page = RwSignal::new(1u32);
    let total_pages = RwSignal::new(1u32);
    let scale_pct = RwSignal::new(115u32);
    let pdf_err = RwSignal::new(Option::<String>::None);
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    let url_sv = StoredValue::new(url);

    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::{closure::Closure, JsCast};

        let cb_slot: StoredValue<Option<Closure<dyn FnMut(u32, String)>>, LocalStorage> =
            StoredValue::new_local(None);

        Effect::new(move |_| {
            let p = page.get();
            let s = (scale_pct.get() as f64) / 100.0;
            let Some(canvas) = canvas_ref.get() else {
                return;
            };
            pdf_err.set(None);
            let cb = Closure::<dyn FnMut(u32, String)>::new(move |num: u32, err: String| {
                if !err.is_empty() {
                    pdf_err.set(Some(err));
                } else if num > 0 {
                    total_pages.set(num);
                }
            });
            let _ = viewer_ffi::render_pdf(
                canvas.unchecked_ref(),
                &url_sv.get_value(),
                p,
                s,
                cb.as_ref().unchecked_ref(),
            );
            cb_slot.set_value(Some(cb));
        });

        on_cleanup(move || {
            cb_slot.set_value(None);
        });
    }

    #[cfg(not(feature = "hydrate"))]
    let _ = &url_sv;

    view! {
        <div class="viewer-subbar">
            <button
                type="button"
                class="btn btn-sm"
                disabled=move || page.get() <= 1
                on:click=move |_| page.update(|p| *p = p.saturating_sub(1).max(1))
            >"Sebelumnya"</button>
            <span class="muted tabular">
                {move || format!("Hal {} / {}", page.get(), total_pages.get())}
            </span>
            <button
                type="button"
                class="btn btn-sm"
                disabled=move || page.get() >= total_pages.get()
                on:click=move |_| page.update(|p| *p = (*p + 1).min(total_pages.get()))
            >"Berikutnya"</button>
            <button
                type="button"
                class="btn btn-sm"
                on:click=move |_| scale_pct.update(|s| *s = s.saturating_sub(20).max(50))
            >"-"</button>
            <span class="muted tabular">{move || format!("{}%", scale_pct.get())}</span>
            <button
                type="button"
                class="btn btn-sm"
                on:click=move |_| scale_pct.update(|s| *s = (*s + 20).min(260))
            >"+"</button>
        </div>
        {move || pdf_err.get().map(|e| view! { <div class="alert alert-error">{e}</div> })}
        <div class="viewer-media-stage">
            <canvas class="pdf-canvas" node_ref=canvas_ref></canvas>
        </div>
    }
}

#[component]
fn DocxViewer(url: String) -> impl IntoView {
    let iframe_ref = NodeRef::<leptos::html::Iframe>::new();
    let docx_err = RwSignal::new(Option::<String>::None);
    let url_sv = StoredValue::new(url);

    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::{closure::Closure, JsCast};

        let cb_slot: StoredValue<Option<Closure<dyn FnMut(String)>>, LocalStorage> =
            StoredValue::new_local(None);

        Effect::new(move |_| {
            let Some(iframe) = iframe_ref.get() else {
                return;
            };
            docx_err.set(None);
            let cb = Closure::<dyn FnMut(String)>::new(move |err: String| {
                if !err.is_empty() {
                    docx_err.set(Some(err));
                }
            });
            viewer_ffi::render_docx(
                iframe.unchecked_ref(),
                &url_sv.get_value(),
                cb.as_ref().unchecked_ref(),
            );
            cb_slot.set_value(Some(cb));
        });

        on_cleanup(move || {
            cb_slot.set_value(None);
        });
    }

    #[cfg(not(feature = "hydrate"))]
    let _ = &url_sv;

    view! {
        <div class="viewer-subbar">
            <span class="muted">"Preview Word (.docx) dirender di browser (sanitasi sandbox). Tata letak dapat berbeda dari Microsoft Word."</span>
        </div>
        {move || docx_err.get().map(|e| view! { <div class="alert alert-error">{e}</div> })}
        <iframe
            class="docx-iframe"
            sandbox=""
            title="Preview dokumen Word"
            node_ref=iframe_ref
        ></iframe>
    }
}

#[component]
fn BinaryInfoViewer(
    name: String,
    ext: String,
    size_bytes: u64,
    download_url: String,
) -> impl IntoView {
    let type_label = if ext == "doc" {
        "Dokumen Word lama (.doc) hanya mendukung unduhan.".to_string()
    } else if ext.is_empty() {
        "File biner / tipe tidak dikenal.".to_string()
    } else {
        format!("Tipe .{ext} tidak memiliki preview inline.")
    };

    view! {
        <div class="viewer-empty-wrap">
            <div class="card binary-info-card">
                <div class="binary-info-title mono">{name}</div>
                <div class="muted tabular">{format!("Ukuran: {}", format_short_size(size_bytes))}</div>
                <p class="muted">{type_label}</p>
                <a href=download_url class="btn btn-primary btn-sm" download>"Unduh File"</a>
            </div>
        </div>
    }
}
