use leptos::prelude::*;
use leptos_router::{
    components::A,
    hooks::{use_navigate, use_params_map},
};

use crate::{
    app::{
        components::{
            badges::{KindBadge, PermissionWarningBadge, StatusBadge},
            icons::IconArrowLeft,
            states::AlertBanner,
            workspace_files::WorkspaceFilesPanel,
        },
        layout::{AppLayout, HeaderConnBadge, HeaderConnTone, ShellConnectionContext},
    },
    protocol::{SessionDto, SessionMessageDto},
    server_fns::{
        sessions::{
            close_session, continue_job_session, create_session, get_session, resume_session,
        },
        system::{cancel_agy_install, get_agy_status},
    },
};

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnState {
    Connecting,
    Connected,
    Reconnecting,
    Disconnected,
}

impl ConnState {
    fn label(self) -> &'static str {
        match self {
            ConnState::Connecting => "Menyambung...",
            ConnState::Connected => "WS Terhubung",
            ConnState::Reconnecting => "Menyambung ulang...",
            ConnState::Disconnected => "WS Terputus",
        }
    }

    fn tone(self) -> HeaderConnTone {
        match self {
            ConnState::Connected => HeaderConnTone::Ok,
            ConnState::Connecting | ConnState::Reconnecting => HeaderConnTone::Warn,
            ConnState::Disconnected => HeaderConnTone::Err,
        }
    }
}

#[cfg(feature = "hydrate")]
mod xterm_ffi {
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlElement;

    #[wasm_bindgen]
    extern "C" {
        pub type TermHandle;

        #[wasm_bindgen(js_namespace = ["window", "RenderRailTerm"], js_name = mount, catch)]
        pub fn mount_term(
            el: &HtmlElement,
            on_input: &js_sys::Function,
            on_resize: &js_sys::Function,
            is_replaying: &js_sys::Function,
        ) -> Result<TermHandle, JsValue>;

        #[wasm_bindgen(method, js_name = writeBase64)]
        pub fn write_base64(this: &TermHandle, b64: &str);

        #[wasm_bindgen(method)]
        pub fn flush(this: &TermHandle);

        #[wasm_bindgen(method)]
        pub fn reset(this: &TermHandle);

        #[wasm_bindgen(method, js_name = fitAndReport)]
        pub fn fit_and_report(this: &TermHandle, force: bool);

        #[wasm_bindgen(method)]
        pub fn focus(this: &TermHandle);

        #[wasm_bindgen(method)]
        pub fn dispose(this: &TermHandle);

        pub type SplitterHandle;

        #[wasm_bindgen(js_namespace = ["window", "RenderRailViewer"], js_name = attachVerticalSplitter)]
        pub fn attach_vertical_splitter(
            handle_el: &HtmlElement,
            top_el: &HtmlElement,
            container_el: &HtmlElement,
        ) -> SplitterHandle;

        #[wasm_bindgen(method)]
        pub fn dispose(this: &SplitterHandle);
    }
}

#[component]
pub fn SessionDetailPage() -> impl IntoView {
    let params = use_params_map();
    let session_id = move || params.read().get("id").unwrap_or_default();
    let shell_conn = use_context::<ShellConnectionContext>();

    let session_status = RwSignal::new(String::from("OPEN"));
    let session_kind = RwSignal::new(String::from("INTERACTIVE"));
    let session_project_id = RwSignal::new(Option::<u64>::None);
    let session_reload_tick = RwSignal::new(0u64);
    let ws_reconnect_tick = RwSignal::new(0u64);
    let confirm_resume = RwSignal::new(Option::<SessionDto>::None);
    let files_collapsed = RwSignal::new(false);
    let mobile_tab = RwSignal::new("terminal");
    let conn_state = RwSignal::new(ConnState::Connecting);
    let ws_error = RwSignal::new(Option::<String>::None);
    // Hanya dipakai untuk sesi JOB (log teks/event terstruktur, bukan xterm).
    let job_logs = RwSignal::new(Vec::<SessionMessageDto>::new());

    let xterm_host_ref = NodeRef::<leptos::html::Div>::new();
    let workspace_split_ref = NodeRef::<leptos::html::Div>::new();
    let terminal_pane_ref = NodeRef::<leptos::html::Div>::new();
    let splitter_handle_ref = NodeRef::<leptos::html::Div>::new();

    #[cfg(feature = "hydrate")]
    let send_fn: RwSignal<Option<std::rc::Rc<dyn Fn(String)>>, LocalStorage> =
        RwSignal::new_local(None);
    #[cfg(feature = "hydrate")]
    let focus_fn: RwSignal<Option<std::rc::Rc<dyn Fn()>>, LocalStorage> =
        RwSignal::new_local(None);
    #[cfg(feature = "hydrate")]
    let refit_fn: RwSignal<Option<std::rc::Rc<dyn Fn()>>, LocalStorage> =
        RwSignal::new_local(None);

    // Sinkronkan status koneksi WS sesi ke header AppShell.
    Effect::new(move |_| {
        if let Some(ctx) = shell_conn {
            let st = conn_state.get();
            ctx.0.set(Some(HeaderConnBadge {
                label: st.label().to_string(),
                tone: st.tone(),
            }));
        }
    });

    on_cleanup(move || {
        if let Some(ctx) = shell_conn {
            ctx.0.set(None);
        }
    });

    let session_res = Resource::new(
        move || (session_id(), session_reload_tick.get()),
        |(id, _)| async move {
            if id.is_empty() {
                return Err(ServerFnError::new("ID sesi tidak valid"));
            }
            get_session(id).await
        },
    );

    Effect::new(move |_| {
        if let Some(Ok(sess)) = session_res.get() {
            session_status.set(sess.status);
            session_kind.set(sess.kind);
            session_project_id.set(sess.project_id);
        }
    });

    let close_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { close_session(id).await }
    });

    let resume_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { resume_session(id).await }
    });

    let continue_job_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { continue_job_session(id).await }
    });

    let cancel_install_action = Action::new(|_: &()| async move { cancel_agy_install().await });
    let open_login_action =
        Action::new(|_: &()| async move { create_session(Some("Login agy".into()), None).await });
    let navigate = use_navigate();
    let nav_after_job_cont = navigate.clone();

    let install_status_res = Resource::new(
        move || (session_kind.get(), session_status.get()),
        |(kind, _)| async move {
            if kind == "INSTALL" {
                get_agy_status().await.ok()
            } else {
                None
            }
        },
    );

    Effect::new(move |_| {
        if let Some(Ok(sess)) = open_login_action.value().get() {
            navigate(&format!("/sessions/{}", sess.id), Default::default());
        } else if let Some(Err(err)) = open_login_action.value().get() {
            ws_error.set(Some(err.to_string()));
        }
    });

    Effect::new(move |_| {
        if let Some(Err(err)) = cancel_install_action.value().get() {
            ws_error.set(Some(err.to_string()));
        }
    });

    Effect::new(move |_| {
        if let Some(Ok(())) = close_action.value().get() {
            session_status.set("CLOSED".to_string());
            session_reload_tick.update(|v| *v += 1);
        } else if let Some(Err(err)) = close_action.value().get() {
            ws_error.set(Some(err.to_string()));
        }
    });

    Effect::new(move |_| {
        if let Some(result) = resume_action.value().get() {
            match result {
                Ok(resumed) => {
                    confirm_resume.set(None);
                    ws_error.set(None);
                    session_status.set(resumed.status);
                    session_reload_tick.update(|v| *v += 1);
                    ws_reconnect_tick.update(|v| *v += 1);
                }
                Err(err) => {
                    confirm_resume.set(None);
                    ws_error.set(Some(err.to_string()));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(result) = continue_job_action.value().get() {
            match result {
                Ok(created) => {
                    ws_error.set(None);
                    nav_after_job_cont(&format!("/sessions/{}", created.id), Default::default());
                }
                Err(err) => {
                    ws_error.set(Some(err.to_string()));
                }
            }
        }
    });

    #[cfg(feature = "hydrate")]
    {
        use std::{cell::RefCell, rc::Rc};

        use wasm_bindgen::{closure::Closure, JsCast};
        use web_sys::{CloseEvent, MessageEvent, WebSocket};

        use crate::protocol::{ClientWsMessage, ReplayAction, ReplayBuffer, ServerWsMessage};

        Effect::new(move |_| {
            let sid = session_id();
            let _reconnect = ws_reconnect_tick.get();
            if sid.is_empty() {
                return;
            }
            let Some(host_el) = xterm_host_ref.get() else {
                return;
            };

            ws_error.set(None);
            job_logs.set(Vec::new());
            conn_state.set(ConnState::Connecting);

            let replay_buf = Rc::new(RefCell::new(ReplayBuffer::new()));
            let active_ws: Rc<RefCell<Option<WebSocket>>> = Rc::new(RefCell::new(None));
            let term_handle: Rc<RefCell<Option<xterm_ffi::TermHandle>>> =
                Rc::new(RefCell::new(None));
            let retry_timer: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));
            let retry_attempt: Rc<RefCell<u32>> = Rc::new(RefCell::new(0));
            let disposed = Rc::new(RefCell::new(false));
            let ws_closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> =
                Rc::new(RefCell::new(Vec::new()));
            let term_closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> =
                Rc::new(RefCell::new(Vec::new()));

            let send_ws_cmd: Rc<dyn Fn(ClientWsMessage)> = {
                let active_ws = active_ws.clone();
                Rc::new(move |cmd: ClientWsMessage| {
                    if let Some(ws) = active_ws.borrow().as_ref() {
                        if ws.ready_state() == WebSocket::OPEN {
                            if let Ok(json) = serde_json::to_string(&cmd) {
                                let _ = ws.send_with_str(&json);
                            }
                        }
                    }
                })
            };

            {
                let on_input_cb = {
                    let send_ws_cmd = send_ws_cmd.clone();
                    Closure::<dyn FnMut(String)>::new(move |data: String| {
                        if session_status.get_untracked() == "OPEN"
                            && session_kind.get_untracked() == "INTERACTIVE"
                        {
                            send_ws_cmd(ClientWsMessage::Input { data });
                        }
                    })
                };

                let on_resize_cb = {
                    let send_ws_cmd = send_ws_cmd.clone();
                    Closure::<dyn FnMut(u16, u16)>::new(move |cols: u16, rows: u16| {
                        if session_kind.get_untracked() == "INTERACTIVE" {
                            send_ws_cmd(ClientWsMessage::Resize { cols, rows });
                        }
                    })
                };

                let is_replaying_cb = {
                    let replay_buf = replay_buf.clone();
                    Closure::<dyn FnMut() -> bool>::new(move || replay_buf.borrow().is_replaying())
                };

                let html_el: &web_sys::HtmlElement = host_el.unchecked_ref();
                match xterm_ffi::mount_term(
                    html_el,
                    on_input_cb.as_ref().unchecked_ref(),
                    on_resize_cb.as_ref().unchecked_ref(),
                    is_replaying_cb.as_ref().unchecked_ref(),
                ) {
                    Ok(handle) => {
                        *term_handle.borrow_mut() = Some(handle);
                    }
                    Err(err) => {
                        ws_error.set(Some(format!("Gagal memuat xterm.js: {err:?}")));
                    }
                }

                term_closures.borrow_mut().push(Box::new(on_input_cb));
                term_closures.borrow_mut().push(Box::new(on_resize_cb));
                term_closures.borrow_mut().push(Box::new(is_replaying_cb));
            }

            {
                let send_ws_cmd = send_ws_cmd.clone();
                send_fn.set(Some(Rc::new(move |data: String| {
                    if session_status.get_untracked() == "OPEN"
                        && session_kind.get_untracked() == "INTERACTIVE"
                    {
                        send_ws_cmd(ClientWsMessage::Input { data });
                    }
                })));
            }

            {
                let term_handle = term_handle.clone();
                focus_fn.set(Some(Rc::new(move || {
                    if let Some(h) = term_handle.borrow().as_ref() {
                        h.focus();
                    }
                })));
            }

            {
                let term_handle = term_handle.clone();
                refit_fn.set(Some(Rc::new(move || {
                    if let Some(h) = term_handle.borrow().as_ref() {
                        h.fit_and_report(true);
                    }
                })));
            }

            fn write_dto_to_view(
                item: SessionMessageDto,
                kind: &str,
                term_handle: &Rc<RefCell<Option<xterm_ffi::TermHandle>>>,
                job_logs: RwSignal<Vec<SessionMessageDto>>,
            ) {
                if kind == "INTERACTIVE" || kind == "INSTALL" {
                    if item.direction == "out" {
                        if let Some(b64) = item.data_b64.as_deref() {
                            if let Some(h) = term_handle.borrow().as_ref() {
                                h.write_base64(b64);
                            }
                        }
                    }
                } else {
                    job_logs.update(|list| list.push(item));
                }
            }

            #[allow(clippy::too_many_arguments)]
            fn connect_socket(
                sid: String,
                replay_buf: Rc<RefCell<ReplayBuffer>>,
                active_ws: Rc<RefCell<Option<WebSocket>>>,
                term_handle: Rc<RefCell<Option<xterm_ffi::TermHandle>>>,
                retry_timer: Rc<RefCell<Option<i32>>>,
                retry_attempt: Rc<RefCell<u32>>,
                disposed: Rc<RefCell<bool>>,
                ws_closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>>,
                send_ws_cmd: Rc<dyn Fn(ClientWsMessage)>,
                job_logs: RwSignal<Vec<SessionMessageDto>>,
                session_status: RwSignal<String>,
                session_kind: RwSignal<String>,
                conn_state: RwSignal<ConnState>,
                ws_error: RwSignal<Option<String>>,
            ) {
                if *disposed.borrow() {
                    return;
                }

                let Some(window) = web_sys::window() else {
                    return;
                };
                let location = window.location();
                let proto = location.protocol().unwrap_or_else(|_| "http:".into());
                let host = location.host().unwrap_or_default();
                let ws_proto = if proto == "https:" { "wss:" } else { "ws:" };
                let last_seq = replay_buf.borrow().last_seq();
                let url = format!("{ws_proto}//{host}/ws/sessions/{sid}?last_seq={last_seq}");

                let ws = match WebSocket::new(&url) {
                    Ok(ws) => ws,
                    Err(_) => {
                        conn_state.set(ConnState::Disconnected);
                        ws_error.set(Some("Gagal membuka koneksi WebSocket".into()));
                        return;
                    }
                };

                *active_ws.borrow_mut() = Some(ws.clone());
                ws_closures.borrow_mut().clear();

                {
                    let retry_attempt = retry_attempt.clone();
                    let term_handle = term_handle.clone();
                    let cb = Closure::<dyn FnMut()>::new(move || {
                        *retry_attempt.borrow_mut() = 0;
                        conn_state.set(ConnState::Connected);
                        ws_error.set(None);
                        if let Some(h) = term_handle.borrow().as_ref() {
                            h.fit_and_report(true);
                        }
                    });
                    ws.set_onopen(Some(cb.as_ref().unchecked_ref()));
                    ws_closures.borrow_mut().push(Box::new(cb));
                }

                {
                    let replay_buf = replay_buf.clone();
                    let term_handle = term_handle.clone();
                    let send_ws_cmd = send_ws_cmd.clone();
                    let cb = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
                        let Some(text) = ev.data().as_string() else {
                            return;
                        };
                        let Ok(parsed) = serde_json::from_str::<ServerWsMessage>(&text) else {
                            return;
                        };
                        match parsed {
                            ServerWsMessage::ReplayStart {
                                from_seq,
                                status,
                                kind,
                            } => {
                                session_status.set(status);
                                session_kind.set(kind);
                                if from_seq == 0 && replay_buf.borrow().last_seq() == 0 {
                                    if let Some(h) = term_handle.borrow().as_ref() {
                                        h.reset();
                                    }
                                }
                                replay_buf.borrow_mut().on_replay_start();
                            }
                            ServerWsMessage::Message {
                                seq,
                                direction,
                                content,
                                data_b64,
                                created_at,
                                replay,
                            } => {
                                let dto = SessionMessageDto {
                                    seq,
                                    direction,
                                    content,
                                    data_b64,
                                    created_at,
                                };
                                let action = replay_buf.borrow_mut().on_message(dto, replay);
                                let kind = session_kind.get_untracked();
                                match action {
                                    ReplayAction::Emit(item) => {
                                        write_dto_to_view(item, &kind, &term_handle, job_logs);
                                    }
                                    ReplayAction::NeedResync => {
                                        let cursor = replay_buf.borrow().last_seq();
                                        send_ws_cmd(ClientWsMessage::Sync { last_seq: cursor });
                                    }
                                    ReplayAction::Buffered | ReplayAction::Ignore => {}
                                }
                            }
                            ServerWsMessage::ReplayEnd { last_seq } => {
                                let res = replay_buf.borrow_mut().on_replay_end(last_seq);
                                let kind = session_kind.get_untracked();
                                for item in res.flushed {
                                    write_dto_to_view(item, &kind, &term_handle, job_logs);
                                }
                                if let Some(h) = term_handle.borrow().as_ref() {
                                    h.flush();
                                    if kind == "INTERACTIVE"
                                        && session_status.get_untracked() == "OPEN"
                                    {
                                        h.fit_and_report(true);
                                    }
                                }
                                if res.need_resync {
                                    let cursor = replay_buf.borrow().last_seq();
                                    send_ws_cmd(ClientWsMessage::Sync { last_seq: cursor });
                                }
                            }
                            ServerWsMessage::ResyncRequired { .. } => {
                                let cursor = replay_buf.borrow().last_seq();
                                send_ws_cmd(ClientWsMessage::Sync { last_seq: cursor });
                            }
                            ServerWsMessage::Closed { status } => {
                                session_status.set(status);
                            }
                            ServerWsMessage::Error { message } => {
                                ws_error.set(Some(message));
                            }
                            ServerWsMessage::Pong => {}
                        }
                    });
                    ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
                    ws_closures.borrow_mut().push(Box::new(cb));
                }

                {
                    let sid = sid.clone();
                    let replay_buf = replay_buf.clone();
                    let active_ws = active_ws.clone();
                    let term_handle = term_handle.clone();
                    let retry_timer = retry_timer.clone();
                    let retry_attempt = retry_attempt.clone();
                    let disposed = disposed.clone();
                    let ws_closures_ref = ws_closures.clone();
                    let send_ws_cmd = send_ws_cmd.clone();

                    let cb = Closure::<dyn FnMut(CloseEvent)>::new(move |_ev: CloseEvent| {
                        if *disposed.borrow() {
                            return;
                        }
                        if session_status.get_untracked() != "OPEN" {
                            conn_state.set(ConnState::Disconnected);
                            return;
                        }

                        conn_state.set(ConnState::Reconnecting);
                        let attempt = {
                            let mut a = retry_attempt.borrow_mut();
                            let cur = *a;
                            *a = cur.saturating_add(1);
                            cur
                        };
                        let delay_ms = (1000i32 << attempt.min(4)).min(15_000);

                        if let Some(win) = web_sys::window() {
                            let sid = sid.clone();
                            let replay_buf = replay_buf.clone();
                            let active_ws = active_ws.clone();
                            let term_handle = term_handle.clone();
                            let retry_timer_inner = retry_timer.clone();
                            let retry_attempt = retry_attempt.clone();
                            let disposed = disposed.clone();
                            let ws_closures_inner = ws_closures_ref.clone();
                            let send_ws_cmd = send_ws_cmd.clone();

                            let timer_cb = Closure::once(move || {
                                *retry_timer_inner.borrow_mut() = None;
                                connect_socket(
                                    sid,
                                    replay_buf,
                                    active_ws,
                                    term_handle,
                                    retry_timer_inner,
                                    retry_attempt,
                                    disposed,
                                    ws_closures_inner,
                                    send_ws_cmd,
                                    job_logs,
                                    session_status,
                                    session_kind,
                                    conn_state,
                                    ws_error,
                                );
                            });
                            if let Ok(handle) = win
                                .set_timeout_with_callback_and_timeout_and_arguments_0(
                                    timer_cb.as_ref().unchecked_ref(),
                                    delay_ms,
                                )
                            {
                                *retry_timer.borrow_mut() = Some(handle);
                            }
                            timer_cb.forget();
                        }
                    });
                    ws.set_onclose(Some(cb.as_ref().unchecked_ref()));
                    ws_closures.borrow_mut().push(Box::new(cb));
                }
            }

            connect_socket(
                sid,
                replay_buf,
                active_ws.clone(),
                term_handle.clone(),
                retry_timer.clone(),
                retry_attempt,
                disposed.clone(),
                ws_closures.clone(),
                send_ws_cmd,
                job_logs,
                session_status,
                session_kind,
                conn_state,
                ws_error,
            );

            let disposed_sv = StoredValue::new_local(disposed);
            let retry_timer_sv = StoredValue::new_local(retry_timer);
            let active_ws_sv = StoredValue::new_local(active_ws);
            let term_handle_sv = StoredValue::new_local(term_handle);
            let ws_closures_sv = StoredValue::new_local(ws_closures);
            let term_closures_sv = StoredValue::new_local(term_closures);

            on_cleanup(move || {
                disposed_sv.with_value(|d| *d.borrow_mut() = true);
                retry_timer_sv.with_value(|t| {
                    if let Some(handle) = t.borrow_mut().take() {
                        if let Some(win) = web_sys::window() {
                            win.clear_timeout_with_handle(handle);
                        }
                    }
                });
                active_ws_sv.with_value(|slot| {
                    if let Some(ws) = slot.borrow_mut().take() {
                        ws.set_onopen(None);
                        ws.set_onmessage(None);
                        ws.set_onclose(None);
                        let _ = ws.close();
                    }
                });
                term_handle_sv.with_value(|slot| {
                    if let Some(h) = slot.borrow_mut().take() {
                        h.dispose();
                    }
                });
                ws_closures_sv.with_value(|c| c.borrow_mut().clear());
                term_closures_sv.with_value(|c| c.borrow_mut().clear());
            });
        });
    }

    #[cfg(feature = "hydrate")]
    {
        use std::{cell::RefCell, rc::Rc};
        use wasm_bindgen::JsCast;

        // Pasang drag-handle splitter vertikal desktop saat panel Files aktif dan tidak dilipat.
        Effect::new(move |_| {
            let show_files =
                session_project_id.get().is_some() && session_kind.get() != "INSTALL";
            let collapsed = files_collapsed.get();
            if !show_files || collapsed {
                if let Some(top_el) = terminal_pane_ref.get() {
                    let html_top: &web_sys::HtmlElement = top_el.unchecked_ref();
                    let _ = html_top.style().remove_property("flex");
                }
                if let Some(refit) = refit_fn.get_untracked() {
                    refit();
                }
                return;
            }
            let (Some(handle), Some(top), Some(container)) = (
                splitter_handle_ref.get(),
                terminal_pane_ref.get(),
                workspace_split_ref.get(),
            ) else {
                return;
            };
            let s_handle = xterm_ffi::attach_vertical_splitter(
                handle.unchecked_ref(),
                top.unchecked_ref(),
                container.unchecked_ref(),
            );
            let slot = StoredValue::new_local(Rc::new(RefCell::new(Some(s_handle))));
            if let Some(refit) = refit_fn.get_untracked() {
                refit();
            }
            on_cleanup(move || {
                slot.with_value(|c| {
                    if let Some(h) = c.borrow_mut().take() {
                        h.dispose();
                    }
                });
            });
        });

        // Refit xterm saat berpindah kembali ke tab Terminal di mobile.
        Effect::new(move |_| {
            if mobile_tab.get() == "terminal" {
                if let Some(refit) = refit_fn.get_untracked() {
                    refit();
                }
            }
        });
    }

    let send_key = move |seq: &'static str| {
        move |_| {
            #[cfg(feature = "hydrate")]
            {
                if let Some(cb) = send_fn.get_untracked() {
                    cb(seq.to_string());
                }
                if let Some(focus) = focus_fn.get_untracked() {
                    focus();
                }
            }
            #[cfg(not(feature = "hydrate"))]
            let _ = seq;
        }
    };

    let focus_terminal = move |_| {
        #[cfg(feature = "hydrate")]
        if let Some(focus) = focus_fn.get_untracked() {
            focus();
        }
    };

    let uses_xterm = move || matches!(session_kind.get().as_str(), "INTERACTIVE" | "INSTALL");
    let is_interactive = move || session_kind.get() == "INTERACTIVE";
    let has_project_files =
        move || session_project_id.get().is_some() && session_kind.get() != "INSTALL";
    let can_send = move || {
        session_status.get() == "OPEN"
            && session_kind.get() == "INTERACTIVE"
            && conn_state.get() == ConnState::Connected
    };

    let on_open_viewer = Callback::new(move |_: ()| {
        mobile_tab.set("viewer");
    });

    view! {
        <AppLayout page_title="Detail Sesi" full_bleed=true>
            <div class="detail-shell">
                <div class="detail-header card">
                    <div class="detail-title-group">
                        <A href="/sessions" attr:class="back-link">
                            <IconArrowLeft/>
                            <span>"Sesi"</span>
                        </A>
                        <Suspense fallback=|| view! { <h1 class="detail-title">"Memuat..."</h1> }>
                            {move || match session_res.get() {
                                Some(Ok(sess)) => view! { <h1 class="detail-title">{sess.name}</h1> }.into_any(),
                                Some(Err(err)) => view! { <h1 class="detail-title">{err.to_string()}</h1> }.into_any(),
                                None => view! { <h1 class="detail-title">"Sesi"</h1> }.into_any(),
                            }}
                        </Suspense>
                    </div>
                    <div class="detail-controls">
                        <Suspense fallback=|| ()>
                            {move || match session_res.get() {
                                Some(Ok(sess)) => {
                                    let is_install = sess.kind == "INSTALL";
                                    let proj_badge = if is_install {
                                        view! { <KindBadge kind="INSTALL"/> }.into_any()
                                    } else {
                                        match (sess.project_id, sess.project_dir_name.as_deref()) {
                                            (Some(_), Some(dir)) => view! {
                                                <span class="badge badge-project">{dir.to_string()}</span>
                                            }.into_any(),
                                            _ => view! {
                                                <span class="badge badge-muted">"project dihapus"</span>
                                            }.into_any(),
                                        }
                                    };
                                    let perm_badge = sess.full_permission_mode.then(|| view! {
                                        <PermissionWarningBadge/>
                                    });
                                    let resume_badge = (sess.resume_count > 0).then(|| view! {
                                        <span class="badge badge-kind tabular">
                                            {format!("dilanjutkan {}x", sess.resume_count)}
                                        </span>
                                    });
                                    let can_resume = sess.kind == "INTERACTIVE"
                                        && matches!(session_status.get().as_str(), "CLOSED" | "DISCONNECTED")
                                        && sess.project_id.is_some();
                                    let can_continue_job = sess.kind == "JOB"
                                        && sess.agy_conversation_id.is_some()
                                        && sess.project_id.is_some();
                                    let sess_for_resume = sess.clone();
                                    let job_sid = sess.id.clone();
                                    view! {
                                        {proj_badge}
                                        {resume_badge}
                                        {perm_badge}
                                        {can_resume.then(move || {
                                            let s = sess_for_resume.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="btn btn-primary btn-sm"
                                                    disabled=move || resume_action.pending().get()
                                                    on:click=move |_| confirm_resume.set(Some(s.clone()))
                                                >
                                                    {move || if resume_action.pending().get() { "Melanjutkan..." } else { "Lanjutkan" }}
                                                </button>
                                            }
                                        })}
                                        {can_continue_job.then(move || view! {
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-sm"
                                                disabled=move || continue_job_action.pending().get()
                                                on:click=move |_| { continue_job_action.dispatch(job_sid.clone()); }
                                            >
                                                {move || if continue_job_action.pending().get() { "Membuat..." } else { "Lanjutkan di sesi baru" }}
                                            </button>
                                        })}
                                    }.into_any()
                                }
                                _ => ().into_any(),
                            }}
                        </Suspense>
                        <StatusBadge status=Signal::derive(move || session_status.get())/>
                        <Show when=has_project_files>
                            <button
                                type="button"
                                class="btn btn-sm desktop-only-btn"
                                on:click=move |_| files_collapsed.update(|v| *v = !*v)
                            >
                                {move || if files_collapsed.get() { "Tampilkan Files" } else { "Sembunyikan Files" }}
                            </button>
                        </Show>
                        <Show when=move || session_status.get() == "OPEN" && session_kind.get() == "INSTALL">
                            <button
                                type="button"
                                class="btn btn-danger btn-sm"
                                disabled=move || cancel_install_action.pending().get()
                                on:click=move |_| { cancel_install_action.dispatch(()); }
                            >
                                "Batal Instalasi"
                            </button>
                        </Show>
                        <Show when=move || session_status.get() == "OPEN" && session_kind.get() != "INSTALL">
                            <button
                                type="button"
                                class="btn btn-danger btn-sm"
                                disabled=move || close_action.pending().get()
                                on:click=move |_| { close_action.dispatch(session_id()); }
                            >
                                "Tutup Sesi"
                            </button>
                        </Show>
                    </div>
                </div>

                {move || ws_error.get().map(|err| view! {
                    <AlertBanner message=err variant="error"/>
                })}

                <Show when=has_project_files>
                    <div class="mobile-seg-tabs" role="tablist" aria-label="Panel sesi">
                        <button
                            type="button"
                            role="tab"
                            class=move || if mobile_tab.get() == "terminal" { "seg-tab seg-tab-active" } else { "seg-tab" }
                            on:click=move |_| mobile_tab.set("terminal")
                        >
                            {move || if is_interactive() { "Terminal" } else { "Log" }}
                        </button>
                        <button
                            type="button"
                            role="tab"
                            class=move || if mobile_tab.get() == "files" { "seg-tab seg-tab-active" } else { "seg-tab" }
                            on:click=move |_| mobile_tab.set("files")
                        >"Files"</button>
                        <button
                            type="button"
                            role="tab"
                            class=move || if mobile_tab.get() == "viewer" { "seg-tab seg-tab-active" } else { "seg-tab" }
                            on:click=move |_| mobile_tab.set("viewer")
                        >"Viewer"</button>
                    </div>
                </Show>

                <div class="workspace-split" node_ref=workspace_split_ref>
                    <div
                        class=move || {
                            if has_project_files() && mobile_tab.get() != "terminal" {
                                "terminal-pane mobile-pane-hidden"
                            } else {
                                "terminal-pane"
                            }
                        }
                        node_ref=terminal_pane_ref
                    >
                        <div class="terminal-wrap card">
                            <div
                                class=move || if uses_xterm() { "xterm-host" } else { "xterm-host hidden" }
                                node_ref=xterm_host_ref
                            ></div>

                            <Show when=move || !uses_xterm()>
                                <div class="terminal-view">
                                    <Show
                                        when=move || job_logs.with(|m| !m.is_empty())
                                        fallback=|| view! { <div class="terminal-empty">"Menunggu log job..."</div> }
                                    >
                                        <For
                                            each=move || job_logs.get()
                                            key=|m| m.seq
                                            children=|msg| {
                                                let text = msg.content.unwrap_or_default();
                                                view! {
                                                    <div class="msg-row">
                                                        <pre class="msg-content">{text}</pre>
                                                    </div>
                                                }
                                            }
                                        />
                                    </Show>
                                </div>
                            </Show>
                        </div>

                        <Show
                            when=move || is_interactive() && session_status.get() == "OPEN"
                            fallback=move || view! {
                                <Show
                                    when=move || session_kind.get() == "INSTALL" && session_status.get() != "OPEN"
                                    fallback=move || view! {
                                        <div class="card muted readonly-bar">
                                            {move || if session_kind.get() == "INSTALL" {
                                                "Instalasi agy sedang berlangsung (output live read-only)..."
                                            } else if !is_interactive() {
                                                "Sesi ini bersifat read-only."
                                            } else {
                                                "Sesi sudah ditutup. Riwayat layar tetap tersimpan dan bisa dibaca kapan saja."
                                            }}
                                        </div>
                                    }
                                >
                                    <Suspense fallback=|| view! { <div class="card muted readonly-bar">"Memeriksa hasil instalasi..."</div> }>
                                        {move || match install_status_res.get().flatten() {
                                            Some(st) => {
                                                let msg = st
                                                    .last_install_result
                                                    .as_ref()
                                                    .map(|r| r.message.clone())
                                                    .unwrap_or_else(|| {
                                                        if st.installed {
                                                            "agy terdeteksi siap dipakai.".into()
                                                        } else {
                                                            "Instalasi selesai. Periksa status agy di Settings.".into()
                                                        }
                                                    });
                                                let ok = st.installed;
                                                view! {
                                                    <div class="card install-result-bar">
                                                        <span>{msg}</span>
                                                        <div class="session-card-actions">
                                                            <A href="/settings" attr:class="btn btn-sm">"Buka Settings"</A>
                                                            {ok.then(move || view! {
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-primary btn-sm"
                                                                    disabled=move || open_login_action.pending().get()
                                                                    on:click=move |_| { open_login_action.dispatch(()); }
                                                                >
                                                                    "Buka sesi untuk login"
                                                                </button>
                                                            })}
                                                        </div>
                                                    </div>
                                                }.into_any()
                                            }
                                            None => view! {
                                                <div class="card muted readonly-bar">"Sesi instalasi telah selesai."</div>
                                            }.into_any(),
                                        }}
                                    </Suspense>
                                </Show>
                            }
                        >
                            <div class="key-toolbar card" role="toolbar" aria-label="Tombol bantu terminal">
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=focus_terminal>"Keyboard"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x1b")>"Esc"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\t")>"Tab"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x03")>"Ctrl+C"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x04")>"Ctrl+D"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x0c")>"Ctrl+L"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x1b[A")>"↑"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x1b[B")>"↓"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x1b[D")>"←"</button>
                                <button type="button" class="key-btn" disabled=move || !can_send() on:click=send_key("\x1b[C")>"→"</button>
                                <button type="button" class="key-btn key-btn-accent" disabled=move || !can_send() on:click=send_key("\r")>"Enter"</button>
                            </div>
                        </Show>
                    </div>

                    <Show when=move || has_project_files() && !files_collapsed.get()>
                        <div
                            class="workspace-splitter"
                            role="separator"
                            aria-orientation="horizontal"
                            aria-label="Ubah ukuran panel terminal dan file"
                            node_ref=splitter_handle_ref
                        >
                            <span class="splitter-grip"></span>
                        </div>
                    </Show>

                    <Show when=has_project_files>
                        <div
                            class=move || {
                                let mut cls = String::from("files-pane card");
                                if files_collapsed.get() {
                                    cls.push_str(" files-pane-collapsed");
                                }
                                if mobile_tab.get() == "terminal" {
                                    cls.push_str(" mobile-pane-hidden");
                                }
                                cls
                            }
                        >
                            <WorkspaceFilesPanel
                                project_id=Signal::derive(move || session_project_id.get().unwrap_or(0))
                                mobile_view=Signal::derive(move || mobile_tab.get())
                                on_open_viewer=on_open_viewer
                            />
                        </div>
                    </Show>
                </div>

                {move || confirm_resume.get().map(|sess| {
                    let sid = sess.id.clone();
                    let dir_label = sess
                        .project_dir_name
                        .clone()
                        .unwrap_or_else(|| "project".to_string());
                    let show_multi_warn = sess.project_interactive_session_count > 1
                        && sess.resume_uses_continue_flag;
                    view! {
                        <div
                            class="modal-backdrop"
                            on:click=move |_| {
                                if !resume_action.pending().get() {
                                    confirm_resume.set(None);
                                }
                            }
                        >
                            <div
                                class="modal-card"
                                role="dialog"
                                aria-modal="true"
                                aria-label="Konfirmasi lanjutkan sesi"
                                on:click=move |ev| ev.stop_propagation()
                            >
                                <h2 class="modal-title">"Lanjutkan Sesi?"</h2>
                                <p class="modal-desc">
                                    {format!(
                                        "Proses baru agy akan dijalankan di folder {dir_label} untuk melanjutkan percakapan sebelumnya pada riwayat sesi '{}'.",
                                        sess.name
                                    )}
                                </p>
                                {show_multi_warn.then(|| view! {
                                    <AlertBanner
                                        message="Project ini memiliki lebih dari satu sesi interaktif — akan melanjutkan percakapan terakhir di project ini.".to_string()
                                        variant="warning"
                                    />
                                })}
                                <div class="modal-actions">
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=move || resume_action.pending().get()
                                        on:click=move |_| confirm_resume.set(None)
                                    >
                                        "Batal"
                                    </button>
                                    <button
                                        type="button"
                                        class="btn btn-primary btn-sm"
                                        disabled=move || resume_action.pending().get()
                                        on:click=move |_| { resume_action.dispatch(sid.clone()); }
                                    >
                                        {move || if resume_action.pending().get() { "Melanjutkan..." } else { "Lanjutkan" }}
                                    </button>
                                </div>
                            </div>
                        </div>
                    }
                })}
            </div>
        </AppLayout>
    }
}
