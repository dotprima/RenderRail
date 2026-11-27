use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{
    app::{
        components::{
            agy_card::AgyStatusCard,
            badges::{KindBadge, PermissionWarningBadge, StatusBadge},
            icons::IconRefresh,
            states::{AlertBanner, EmptyState, ListSkeleton},
        },
        layout::AppLayout,
    },
    protocol::SessionDto,
    server_fns::{
        projects::list_projects,
        sessions::{
            close_session, continue_job_session, create_session, list_sessions, resume_session,
        },
        system::get_system_status,
    },
};

#[component]
pub fn SessionsPage() -> impl IntoView {
    let status_filter = RwSignal::new(String::from("ALL"));
    let refresh_tick = RwSignal::new(0u64);
    let new_name = RwSignal::new(String::new());
    let selected_project = RwSignal::new(String::new());
    let confirm_resume = RwSignal::new(Option::<SessionDto>::None);
    let action_error = RwSignal::new(Option::<String>::None);
    let navigate = use_navigate();
    let nav_after_resume = navigate.clone();
    let nav_after_job_cont = navigate.clone();

    let system_res = Resource::new(|| (), |_| get_system_status());
    let projects_res = Resource::new(move || refresh_tick.get(), |_| list_projects());

    let sessions_res = Resource::new(
        move || (status_filter.get(), refresh_tick.get()),
        |(filter, _)| async move {
            let opt = if filter == "ALL" { None } else { Some(filter) };
            list_sessions(opt).await
        },
    );

    let create_action = Action::new(move |(name, project_id): &(Option<String>, Option<u64>)| {
        let name = name.clone();
        let project_id = *project_id;
        async move { create_session(name, project_id).await }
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

    Effect::new(move |_| {
        if let Some(result) = create_action.value().get() {
            match result {
                Ok(created) => {
                    action_error.set(None);
                    new_name.set(String::new());
                    selected_project.set(String::new());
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
        if let Some(result) = resume_action.value().get() {
            match result {
                Ok(resumed) => {
                    action_error.set(None);
                    confirm_resume.set(None);
                    refresh_tick.update(|v| *v += 1);
                    nav_after_resume(&format!("/sessions/{}", resumed.id), Default::default());
                }
                Err(err) => {
                    confirm_resume.set(None);
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(result) = continue_job_action.value().get() {
            match result {
                Ok(created) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                    nav_after_job_cont(&format!("/sessions/{}", created.id), Default::default());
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
        let name_opt = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        let pid_opt = selected_project.get().trim().parse::<u64>().ok();
        create_action.dispatch((name_opt, pid_opt));
    };

    view! {
        <AppLayout page_title="Sesi">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Sesi Terminal"</h1>
                    <p class="page-subtitle">
                        "Setiap sesi berjalan persisten di folder project-N masing-masing dan tetap hidup meski browser ditutup."
                    </p>
                </div>
                <Suspense fallback=|| ()>
                    {move || match system_res.get() {
                        Some(Ok(st)) if st.interactive_full_permission => view! {
                            <PermissionWarningBadge/>
                        }.into_any(),
                        _ => ().into_any(),
                    }}
                </Suspense>
            </div>

            <AgyStatusCard compact=true/>

            {move || action_error.get().map(|msg| view! {
                <AlertBanner message=msg variant="error"/>
            })}

            <form class="card create-grid" on:submit=on_create>
                <div class="create-field">
                    <label class="form-label" for="session-name">"Nama (opsional)"</label>
                    <input
                        id="session-name"
                        type="text"
                        class="input"
                        placeholder="Kosong = project-N"
                        prop:value=move || new_name.get()
                        on:input=move |ev| new_name.set(event_target_value(&ev))
                        maxlength="255"
                    />
                </div>
                <div class="create-field">
                    <label class="form-label" for="session-project">"Workspace Project"</label>
                    <select
                        id="session-project"
                        class="select"
                        prop:value=move || selected_project.get()
                        on:change=move |ev| selected_project.set(event_target_value(&ev))
                    >
                        <option value="">"Project baru (default)"</option>
                        <Suspense fallback=|| ()>
                            {move || match projects_res.get() {
                                Some(Ok(list)) => list.into_iter().filter(|p| !p.dir_missing).map(|p| {
                                    let val = p.id.to_string();
                                    let label = if p.name == p.dir_name {
                                        p.dir_name
                                    } else {
                                        format!("{} ({})", p.name, p.dir_name)
                                    };
                                    view! { <option value=val>{label}</option> }
                                }).collect_view().into_any(),
                                _ => ().into_any(),
                            }}
                        </Suspense>
                    </select>
                </div>
                <div class="create-submit">
                    <button
                        type="submit"
                        class="btn btn-primary btn-block"
                        disabled=move || create_action.pending().get()
                    >
                        {move || if create_action.pending().get() { "Membuat..." } else { "Mulai Sesi Baru" }}
                    </button>
                </div>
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
                            description="Buat sesi baru di atas untuk mengalokasikan project-N dan menjalankan Antigravity CLI."
                        />
                    }.into_any(),
                    Some(Ok(list)) => view! {
                        <div class="session-list">
                            {list.into_iter().map(|s| {
                                render_session_card(
                                    s,
                                    close_action,
                                    confirm_resume,
                                    continue_job_action,
                                )
                            }).collect_view()}
                        </div>
                    }.into_any(),
                    Some(Err(err)) => view! {
                        <AlertBanner message=clean_error(&err) variant="error"/>
                    }.into_any(),
                    None => view! { <ListSkeleton rows=3/> }.into_any(),
                }}
            </Suspense>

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
        </AppLayout>
    }
}

fn render_session_card(
    session: SessionDto,
    close_action: Action<String, Result<(), ServerFnError>>,
    confirm_resume: RwSignal<Option<SessionDto>>,
    continue_job_action: Action<String, Result<SessionDto, ServerFnError>>,
) -> impl IntoView {
    let is_open = session.status == "OPEN";
    let can_resume = session.kind == "INTERACTIVE"
        && matches!(session.status.as_str(), "CLOSED" | "DISCONNECTED")
        && session.project_id.is_some();
    let can_continue_job = session.kind == "JOB"
        && session.agy_conversation_id.is_some()
        && session.project_id.is_some();
    let resume_count = session.resume_count;
    let status_val = session.status.clone();
    let detail_href = format!("/sessions/{}", session.id);
    let close_id = session.id.clone();
    let job_cont_id = session.id.clone();
    let session_for_resume = session.clone();

    let project_badge = if session.kind == "INSTALL" {
        ().into_any()
    } else {
        match (&session.project_id, &session.project_dir_name) {
            (Some(_), Some(dir)) => view! {
                <span class="badge badge-project">{dir.clone()}</span>
            }
            .into_any(),
            _ => view! {
                <span class="badge badge-muted">"project dihapus"</span>
            }
            .into_any(),
        }
    };

    view! {
        <article class="card session-card">
            <div class="session-card-main">
                <div class="session-card-title-row">
                    <A href=detail_href.clone() attr:class="session-name">{session.name}</A>
                    <StatusBadge status=Signal::derive(move || status_val.clone())/>
                    <KindBadge kind=session.kind/>
                    {project_badge}
                    {(resume_count > 0).then(|| view! {
                        <span class="badge badge-kind tabular">
                            {format!("dilanjutkan {resume_count}x")}
                        </span>
                    })}
                </div>
                <div class="muted session-meta tabular">
                    <span>"Dibuat " {session.created_at} " UTC"</span>
                    {session.last_resumed_at.map(|r| view! { <span>" · Dilanjutkan " {r} " UTC"</span> })}
                    {session.closed_at.map(|c| view! { <span>" · Ditutup " {c} " UTC"</span> })}
                </div>
            </div>
            <div class="session-card-actions">
                <A href=detail_href attr:class="btn btn-sm">"Buka"</A>
                {can_resume.then(move || {
                    let s = session_for_resume.clone();
                    view! {
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            on:click=move |_| confirm_resume.set(Some(s.clone()))
                        >
                            "Lanjutkan"
                        </button>
                    }
                })}
                {can_continue_job.then(move || view! {
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=move || continue_job_action.pending().get()
                        on:click=move |_| { continue_job_action.dispatch(job_cont_id.clone()); }
                    >
                        {move || if continue_job_action.pending().get() { "Membuat..." } else { "Lanjutkan di sesi baru" }}
                    </button>
                })}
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
