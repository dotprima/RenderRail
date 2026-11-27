use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_params_map};

use crate::{
    ansi::sanitize_ansi,
    app::layout::AppLayout,
    protocol::SessionMessageDto,
    server_fns::sessions::{close_session, get_session},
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
            ConnState::Connected => "Terhubung",
            ConnState::Reconnecting => "Menyambung ulang...",
            ConnState::Disconnected => "Terputus",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            ConnState::Connected => "conn-pill conn-ok",
            ConnState::Connecting | ConnState::Reconnecting => "conn-pill conn-warn",
            ConnState::Disconnected => "conn-pill conn-err",
        }
    }
}

#[component]
pub fn SessionDetailPage() -> impl IntoView {
    let params = use_params_map();
    let session_id = move || params.read().get("id").unwrap_or_default();

    let messages = RwSignal::new(Vec::<SessionMessageDto>::new());
    let session_status = RwSignal::new(String::from("OPEN"));
    let session_kind = RwSignal::new(String::from("INTERACTIVE"));
    let conn_state = RwSignal::new(ConnState::Connecting);
    let ws_error = RwSignal::new(Option::<String>::None);
    let input_text = RwSignal::new(String::new());
    let stick_to_bottom = RwSignal::new(true);

    let scroll_ref = NodeRef::<leptos::html::Div>::new();

    #[cfg(feature = "hydrate")]
    let send_fn: RwSignal<Option<std::rc::Rc<dyn Fn(String)>>, LocalStorage> =
        RwSignal::new_local(None);

    let session_res = Resource::new(session_id, |id| async move {
        if id.is_empty() {
            return Err(ServerFnError::new("ID sesi tidak valid"));
        }
        get_session(id).await
    });

    Effect::new(move |_| {
        if let Some(Ok(sess)) = session_res.get() {
            session_status.set(sess.status);
            session_kind.set(sess.kind);
        }
    });

    let close_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { close_session(id).await }
    });

    Effect::new(move |_| {
        if let Some(Ok(())) = close_action.value().get() {
            session_status.set("CLOSED".to_string());
        } else if let Some(Err(err)) = close_action.value().get() {
            ws_error.set(Some(err.to_string()));
        }
    });

    // Auto-scroll ke bawah bila pengguna berada di dekat dasar viewport.
    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        let _len = messages.with(|m| m.len());
        if stick_to_bottom.get_untracked() {
            if let Some(el) = scroll_ref.get() {
                el.set_scroll_top(el.scroll_height());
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
            if sid.is_empty() {
                return;
            }

            messages.set(Vec::new());
            ws_error.set(None);
            conn_state.set(ConnState::Connecting);

            let replay_buf = Rc::new(RefCell::new(ReplayBuffer::new()));
            let active_ws: Rc<RefCell<Option<WebSocket>>> = Rc::new(RefCell::new(None));
            let retry_timer: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));
            let retry_attempt: Rc<RefCell<u32>> = Rc::new(RefCell::new(0));
            let disposed = Rc::new(RefCell::new(false));
            // Simpan closure agar tidak ter-drop selama socket/timer masih hidup.
            let closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> =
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

            let send_input_cb: Rc<dyn Fn(String)> = {
                let send_ws_cmd = send_ws_cmd.clone();
                Rc::new(move |data: String| {
                    send_ws_cmd(ClientWsMessage::Input { data });
                })
            };
            send_fn.set(Some(send_input_cb));

            fn connect_socket(
                sid: String,
                replay_buf: Rc<RefCell<ReplayBuffer>>,
                active_ws: Rc<RefCell<Option<WebSocket>>>,
                retry_timer: Rc<RefCell<Option<i32>>>,
                retry_attempt: Rc<RefCell<u32>>,
                disposed: Rc<RefCell<bool>>,
                closures: Rc<RefCell<Vec<Box<dyn std::any::Any>>>>,
                send_ws_cmd: Rc<dyn Fn(ClientWsMessage)>,
                messages: RwSignal<Vec<SessionMessageDto>>,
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
                closures.borrow_mut().clear();

                // onopen
                {
                    let retry_attempt = retry_attempt.clone();
                    let send_ws_cmd = send_ws_cmd.clone();
                    let cb = Closure::<dyn FnMut()>::new(move || {
                        *retry_attempt.borrow_mut() = 0;
                        conn_state.set(ConnState::Connected);
                        ws_error.set(None);
                        // Kirim ukuran terminal awal yang wajar untuk desktop/HP.
                        let cols = web_sys::window()
                            .and_then(|w| w.inner_width().ok())
                            .and_then(|v| v.as_f64())
                            .map(|w| ((w / 9.0) as u16).clamp(40, 140))
                            .unwrap_or(100);
                        send_ws_cmd(ClientWsMessage::Resize { cols, rows: 32 });
                    });
                    ws.set_onopen(Some(cb.as_ref().unchecked_ref()));
                    closures.borrow_mut().push(Box::new(cb));
                }

                // onmessage
                {
                    let replay_buf = replay_buf.clone();
                    let send_ws_cmd = send_ws_cmd.clone();
                    let cb = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
                        let Some(text) = ev.data().as_string() else {
                            return;
                        };
                        let Ok(parsed) = serde_json::from_str::<ServerWsMessage>(&text) else {
                            return;
                        };
                        match parsed {
                            ServerWsMessage::ReplayStart { status, kind, .. } => {
                                session_status.set(status);
                                session_kind.set(kind);
                                replay_buf.borrow_mut().on_replay_start();
                            }
                            ServerWsMessage::Message {
                                seq,
                                direction,
                                content,
                                created_at,
                                replay,
                            } => {
                                let dto = SessionMessageDto {
                                    seq,
                                    direction,
                                    content,
                                    created_at,
                                };
                                let action = replay_buf.borrow_mut().on_message(dto, replay);
                                match action {
                                    ReplayAction::Emit(item) => {
                                        messages.update(|list| list.push(item));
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
                                if !res.flushed.is_empty() {
                                    messages.update(|list| list.extend(res.flushed));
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
                    closures.borrow_mut().push(Box::new(cb));
                }

                // onclose -> auto-reconnect dengan exponential backoff selama sesi masih OPEN
                {
                    let sid = sid.clone();
                    let replay_buf = replay_buf.clone();
                    let active_ws = active_ws.clone();
                    let retry_timer = retry_timer.clone();
                    let retry_attempt = retry_attempt.clone();
                    let disposed = disposed.clone();
                    let closures_ref = closures.clone();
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
                            let retry_timer_inner = retry_timer.clone();
                            let retry_attempt = retry_attempt.clone();
                            let disposed = disposed.clone();
                            let closures_inner = closures_ref.clone();
                            let send_ws_cmd = send_ws_cmd.clone();

                            let timer_cb = Closure::once(move || {
                                *retry_timer_inner.borrow_mut() = None;
                                connect_socket(
                                    sid,
                                    replay_buf,
                                    active_ws,
                                    retry_timer_inner,
                                    retry_attempt,
                                    disposed,
                                    closures_inner,
                                    send_ws_cmd,
                                    messages,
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
                    closures.borrow_mut().push(Box::new(cb));
                }
            }

            connect_socket(
                sid,
                replay_buf,
                active_ws.clone(),
                retry_timer.clone(),
                retry_attempt,
                disposed.clone(),
                closures.clone(),
                send_ws_cmd,
                messages,
                session_status,
                session_kind,
                conn_state,
                ws_error,
            );

            let disposed_sv = StoredValue::new_local(disposed);
            let retry_timer_sv = StoredValue::new_local(retry_timer);
            let active_ws_sv = StoredValue::new_local(active_ws);
            let closures_sv = StoredValue::new_local(closures);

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
                closures_sv.with_value(|c| c.borrow_mut().clear());
            });
        });
    }

    let on_scroll = move |_| {
        #[cfg(feature = "hydrate")]
        if let Some(el) = scroll_ref.get() {
            let distance = el.scroll_height() - el.scroll_top() - el.client_height();
            stick_to_bottom.set(distance <= 48);
        }
    };

    let jump_to_bottom = move |_| {
        stick_to_bottom.set(true);
        #[cfg(feature = "hydrate")]
        if let Some(el) = scroll_ref.get() {
            el.set_scroll_top(el.scroll_height());
        }
    };

    let on_send_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = input_text.get();
        if text.is_empty() {
            return;
        }
        #[cfg(feature = "hydrate")]
        if let Some(cb) = send_fn.get_untracked() {
            cb(format!("{text}\n"));
            input_text.set(String::new());
            stick_to_bottom.set(true);
        }
    };

    let on_ctrl_c = move |_| {
        #[cfg(feature = "hydrate")]
        if let Some(cb) = send_fn.get_untracked() {
            cb("\x03".to_string());
        }
    };

    let can_send = move || {
        session_status.get() == "OPEN"
            && session_kind.get() == "INTERACTIVE"
            && conn_state.get() == ConnState::Connected
    };

    view! {
        <AppLayout>
            <div class="detail-shell">
                <div class="detail-header card">
                    <div class="detail-title-group">
                        <A href="/sessions" attr:class="back-link">"← Sesi"</A>
                        <Suspense fallback=|| view! { <h1 class="page-title">"Memuat..."</h1> }>
                            {move || match session_res.get() {
                                Some(Ok(sess)) => view! { <h1 class="page-title">{sess.name}</h1> }.into_any(),
                                Some(Err(err)) => view! { <h1 class="page-title">{err.to_string()}</h1> }.into_any(),
                                None => view! { <h1 class="page-title">"Sesi"</h1> }.into_any(),
                            }}
                        </Suspense>
                    </div>
                    <div class="detail-controls">
                        <span class=move || match session_status.get().as_str() {
                            "OPEN" => "badge badge-open",
                            "DISCONNECTED" => "badge badge-disconnected",
                            _ => "badge badge-closed",
                        }>
                            {move || session_status.get()}
                        </span>
                        <span class=move || conn_state.get().css_class()>
                            {move || conn_state.get().label()}
                        </span>
                        <Show when=move || session_status.get() == "OPEN">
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
                    <div class="alert alert-error" role="alert">{err}</div>
                })}

                <div class="terminal-wrap card">
                    <div class="terminal-view" node_ref=scroll_ref on:scroll=on_scroll>
                        <Show
                            when=move || messages.with(|m| !m.is_empty())
                            fallback=|| view! { <div class="muted terminal-empty">"Menunggu output dari proses..."</div> }
                        >
                            <For
                                each=move || messages.get()
                                key=|m| m.seq
                                children=|msg| {
                                    let clean = sanitize_ansi(&msg.content);
                                    let is_in = msg.direction == "in";
                                    view! {
                                        <div class=if is_in { "msg-row msg-in" } else { "msg-row msg-out" }>
                                            <pre class="msg-content">{clean}</pre>
                                        </div>
                                    }
                                }
                            />
                        </Show>
                    </div>

                    <Show when=move || !stick_to_bottom.get()>
                        <button type="button" class="btn btn-sm jump-btn" on:click=jump_to_bottom>
                            "Ke bawah"
                        </button>
                    </Show>
                </div>

                <Show
                    when=move || session_kind.get() == "INTERACTIVE" && session_status.get() == "OPEN"
                    fallback=move || view! {
                        <div class="card muted readonly-bar">
                            {move || if session_kind.get() == "JOB" {
                                "Sesi job bersifat read-only."
                            } else {
                                "Sesi sudah ditutup. Riwayat tetap tersimpan dan bisa dibaca kapan saja."
                            }}
                        </div>
                    }
                >
                    <form class="input-bar card" on:submit=on_send_submit>
                        <input
                            type="text"
                            class="input input-mono"
                            placeholder="Ketik perintah lalu Enter..."
                            prop:value=move || input_text.get()
                            on:input=move |ev| input_text.set(event_target_value(&ev))
                            disabled=move || !can_send()
                            autocomplete="off"
                            autocapitalize="off"
                            spellcheck="false"
                        />
                        <button
                            type="button"
                            class="btn btn-sm"
                            title="Kirim Ctrl+C"
                            disabled=move || !can_send()
                            on:click=on_ctrl_c
                        >
                            "Ctrl+C"
                        </button>
                        <button
                            type="submit"
                            class="btn btn-primary"
                            disabled=move || !can_send()
                        >
                            "Kirim"
                        </button>
                    </form>
                </Show>
            </div>
        </AppLayout>
    }
}
