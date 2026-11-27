use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{
    app::{
        components::{
            badges::{KindBadge, StatusBadge},
            icons::IconRefresh,
            states::{AlertBanner, EmptyState, ListSkeleton},
        },
        layout::AppLayout,
    },
    protocol::SessionDto,
    server_fns::sessions::{close_session, create_session, list_sessions},
};

#[component]
pub fn SessionsPage() -> impl IntoView {
    let status_filter = RwSignal::new(String::from("ALL"));
    let refresh_tick = RwSignal::new(0u64);
    let new_name = RwSignal::new(String::new());
    let action_error = RwSignal::new(Option::<String>::None);
    let navigate = use_navigate();

    let sessions_res = Resource::new(
        move || (status_filter.get(), refresh_tick.get()),
        |(filter, _)| async move {
            let opt = if filter == "ALL" { None } else { Some(filter) };
            list_sessions(opt).await
        },
    );

    let create_action = Action::new(move |name: &Option<String>| {
        let name = name.clone();
        async move { create_session(name).await }
    });

    let close_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { close_session(id).await }
    });

    Effect::new(move |_| {
        if let Some(result) = create_action.value().get() {
            match result {
                Ok(created) => {
                    action_error.set(None);
                    new_name.set(String::new());
                    refresh_tick.update(|v| *v += 1);
                    navigate(&format!("/sessions/{}", created.id), Default::default());
                }
                Err(err) => {
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(result) = close_action.value().get() {
            match result {
                Ok(()) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => {
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    let on_create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let trimmed = new_name.get().trim().to_string();
        let opt = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        create_action.dispatch(opt);
    };

    view! {
        <AppLayout page_title="Sesi">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Sesi Terminal"</h1>
                    <p class="page-subtitle">
                        "Sesi PTY berjalan persisten di server dan tetap aktif meski tab browser ditutup."
                    </p>
                </div>
            </div>

            {move || action_error.get().map(|msg| view! {
                <AlertBanner message=msg variant="error"/>
            })}

            <form class="card create-bar" on:submit=on_create>
                <input
                    type="text"
                    class="input"
                    aria-label="Nama sesi"
                    placeholder="Nama sesi (opsional)"
                    prop:value=move || new_name.get()
                    on:input=move |ev| new_name.set(event_target_value(&ev))
                    maxlength="255"
                />
                <button
                    type="submit"
                    class="btn btn-primary"
                    disabled=move || create_action.pending().get()
                >
                    {move || if create_action.pending().get() { "Membuat..." } else { "Mulai Sesi Baru" }}
                </button>
            </form>

            <div class="filter-bar">
                {["ALL", "OPEN", "CLOSED", "DISCONNECTED"].into_iter().map(|st| {
                    let label = match st {
                        "ALL" => "Semua",
                        other => other,
                    };
                    view! {
                        <button
                            type="button"
                            class=move || if status_filter.get() == st { "chip chip-active" } else { "chip" }
                            on:click=move |_| status_filter.set(st.to_string())
                        >
                            {label}
                        </button>
                    }
                }).collect_view()}
                <button
                    type="button"
                    class="chip chip-refresh"
                    on:click=move |_| refresh_tick.update(|v| *v += 1)
                >
                    <IconRefresh/>
                    <span>"Muat ulang"</span>
                </button>
            </div>

            <Suspense fallback=|| view! { <ListSkeleton rows=3/> }>
                {move || match sessions_res.get() {
                    Some(Ok(list)) if list.is_empty() => view! {
                        <EmptyState
                            title="Belum ada sesi"
                            description="Buat sesi baru di atas untuk menjalankan Antigravity CLI secara interaktif dari browser."
                        />
                    }.into_any(),
                    Some(Ok(list)) => view! {
                        <div class="session-list">
                            {list.into_iter().map(|s| render_session_card(s, close_action)).collect_view()}
                        </div>
                    }.into_any(),
                    Some(Err(err)) => view! {
                        <AlertBanner message=clean_error(&err) variant="error"/>
                    }.into_any(),
                    None => view! { <ListSkeleton rows=3/> }.into_any(),
                }}
            </Suspense>
        </AppLayout>
    }
}

fn render_session_card(
    session: SessionDto,
    close_action: Action<String, Result<(), ServerFnError>>,
) -> impl IntoView {
    let is_open = session.status == "OPEN";
    let status_val = session.status.clone();
    let detail_href = format!("/sessions/{}", session.id);
    let close_id = session.id.clone();

    view! {
        <article class="card session-card">
            <div class="session-card-main">
                <div class="session-card-title-row">
                    <A href=detail_href.clone() attr:class="session-name">{session.name}</A>
                    <StatusBadge status=Signal::derive(move || status_val.clone())/>
                    <KindBadge kind=session.kind/>
                </div>
                <div class="muted session-meta tabular">
                    <span>"Dibuat " {session.created_at} " UTC"</span>
                    {session.closed_at.map(|c| view! { <span>" · Ditutup " {c} " UTC"</span> })}
                </div>
            </div>
            <div class="session-card-actions">
                <A href=detail_href attr:class="btn btn-sm">"Buka"</A>
                {is_open.then(move || view! {
                    <button
                        type="button"
                        class="btn btn-danger btn-sm"
                        disabled=move || close_action.pending().get()
                        on:click=move |_| { close_action.dispatch(close_id.clone()); }
                    >
                        "Tutup Sesi"
                    </button>
                })}
            </div>
        </article>
    }
}

fn clean_error(err: &ServerFnError) -> String {
    let msg = err.to_string();
    msg.strip_prefix("error running server function: ")
        .unwrap_or(&msg)
        .to_string()
}
