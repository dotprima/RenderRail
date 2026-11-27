use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use crate::{
    app::{
        components::{
            icons::IconRefresh,
            states::{AlertBanner, EmptyState, ListSkeleton},
        },
        layout::AppLayout,
    },
    protocol::ProjectDto,
    server_fns::{
        projects::{delete_project, list_projects, rename_project},
        sessions::create_session,
    },
};

#[component]
pub fn ProjectsPage() -> impl IntoView {
    let refresh_tick = RwSignal::new(0u64);
    let action_error = RwSignal::new(Option::<String>::None);
    let action_notice = RwSignal::new(Option::<String>::None);
    let renaming_id = RwSignal::new(Option::<u64>::None);
    let rename_input = RwSignal::new(String::new());
    let confirm_delete_id = RwSignal::new(Option::<u64>::None);
    let navigate = use_navigate();

    let projects_res = Resource::new(move || refresh_tick.get(), |_| list_projects());

    let rename_action = Action::new(move |(id, name): &(u64, String)| {
        let id = *id;
        let name = name.clone();
        async move { rename_project(id, name).await }
    });

    let delete_action = Action::new(move |id: &u64| {
        let id = *id;
        async move { delete_project(id).await }
    });

    let start_session_action = Action::new(move |project_id: &u64| {
        let project_id = *project_id;
        async move { create_session(None, Some(project_id)).await }
    });

    Effect::new(move |_| {
        if let Some(res) = rename_action.value().get() {
            match res {
                Ok(()) => {
                    action_error.set(None);
                    action_notice.set(Some("Nama tampilan project diperbarui.".into()));
                    renaming_id.set(None);
                    rename_input.set(String::new());
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => {
                    action_notice.set(None);
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(res) = delete_action.value().get() {
            match res {
                Ok(()) => {
                    action_error.set(None);
                    action_notice.set(Some(
                        "Project, folder fisik, dan pin Drive terkait telah dihapus.".into(),
                    ));
                    confirm_delete_id.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => {
                    action_notice.set(None);
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(res) = start_session_action.value().get() {
            match res {
                Ok(sess) => {
                    action_error.set(None);
                    navigate(&format!("/sessions/{}", sess.id), Default::default());
                }
                Err(err) => {
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    view! {
        <AppLayout page_title="Projects">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Projects"</h1>
                    <p class="page-subtitle">
                        "Folder project-N dibuat otomatis untuk setiap sesi dan job baru. Rename hanya mengubah nama tampilan; nama folder tetap."
                    </p>
                </div>
                <button
                    type="button"
                    class="chip"
                    on:click=move |_| refresh_tick.update(|v| *v += 1)
                >
                    <IconRefresh/>
                    <span>"Muat ulang"</span>
                </button>
            </div>

            {move || action_error.get().map(|msg| view! {
                <AlertBanner message=msg variant="error"/>
            })}
            {move || action_notice.get().map(|msg| view! {
                <AlertBanner message=msg variant="success"/>
            })}

            <Suspense fallback=|| view! { <ListSkeleton rows=3/> }>
                {move || match projects_res.get() {
                    Some(Ok(list)) if list.is_empty() => view! {
                        <EmptyState
                            title="Belum ada project"
                            description="Mulai sesi baru atau kirim job di halaman Antrean untuk membuat folder project-1 secara otomatis."
                        />
                    }.into_any(),
                    Some(Ok(list)) => view! {
                        <div class="project-list">
                            {list.into_iter().map(|p| {
                                render_project_card(
                                    p,
                                    renaming_id,
                                    rename_input,
                                    confirm_delete_id,
                                    rename_action,
                                    delete_action,
                                    start_session_action,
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
        </AppLayout>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_project_card(
    project: ProjectDto,
    renaming_id: RwSignal<Option<u64>>,
    rename_input: RwSignal<String>,
    confirm_delete_id: RwSignal<Option<u64>>,
    rename_action: Action<(u64, String), Result<(), ServerFnError>>,
    delete_action: Action<u64, Result<(), ServerFnError>>,
    start_session_action: Action<u64, Result<crate::protocol::SessionDto, ServerFnError>>,
) -> impl IntoView {
    let pid = project.id;
    let current_name = project.name.clone();
    let has_active = project.active_session_count > 0 || project.active_job_count > 0;
    let size_text = format_bytes(project.size_bytes);
    let last_mod = project
        .last_modified
        .unwrap_or_else(|| project.created_at.clone());

    view! {
        <article class="card project-card">
            <div class="project-card-head">
                <div class="project-title-block">
                    <div class="session-card-title-row">
                        <span class="session-name">{project.name}</span>
                        <span class="badge badge-project">{project.dir_name}</span>
                        {project.dir_missing.then(|| view! {
                            <span class="badge badge-danger">"Folder hilang"</span>
                        })}
                        {has_active.then(|| view! {
                            <span class="badge badge-processing">"Aktif"</span>
                        })}
                    </div>
                    <div class="project-stats muted tabular">
                        <span>{size_text}</span>
                        <span>" · " {project.file_count} " file"</span>
                        <span>" · Diubah " {last_mod} " UTC"</span>
                        <span>" · " {project.session_count} " sesi, " {project.job_count} " job"</span>
                    </div>
                </div>

                <div class="session-card-actions">
                    <button
                        type="button"
                        class="btn btn-primary btn-sm"
                        disabled=move || project.dir_missing || start_session_action.pending().get()
                        on:click=move |_| { start_session_action.dispatch(pid); }
                    >
                        "Sesi Baru"
                    </button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        on:click=move |_| {
                            confirm_delete_id.set(None);
                            if renaming_id.get_untracked() == Some(pid) {
                                renaming_id.set(None);
                            } else {
                                rename_input.set(current_name.clone());
                                renaming_id.set(Some(pid));
                            }
                        }
                    >
                        "Rename"
                    </button>
                    <button
                        type="button"
                        class="btn btn-danger btn-sm"
                        disabled=has_active
                        title=if has_active {
                            "Tutup sesi OPEN dan tunggu job aktif selesai sebelum menghapus project"
                        } else {
                            "Hapus project dan folder fisiknya"
                        }
                        on:click=move |_| {
                            renaming_id.set(None);
                            confirm_delete_id.set(Some(pid));
                        }
                    >
                        "Hapus"
                    </button>
                </div>
            </div>

            <Show when=move || renaming_id.get() == Some(pid)>
                <form
                    class="project-inline-bar"
                    on:submit=move |ev: leptos::ev::SubmitEvent| {
                        ev.prevent_default();
                        let next = rename_input.get().trim().to_string();
                        if !next.is_empty() {
                            rename_action.dispatch((pid, next));
                        }
                    }
                >
                    <input
                        type="text"
                        class="input input-sm"
                        aria-label="Nama tampilan baru"
                        prop:value=move || rename_input.get()
                        on:input=move |ev| rename_input.set(event_target_value(&ev))
                        maxlength="255"
                        required
                    />
                    <button
                        type="submit"
                        class="btn btn-primary btn-sm"
                        disabled=move || rename_action.pending().get()
                    >
                        "Simpan"
                    </button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        on:click=move |_| renaming_id.set(None)
                    >
                        "Batal"
                    </button>
                </form>
            </Show>

            <Show when=move || confirm_delete_id.get() == Some(pid)>
                <div class="project-confirm-bar" role="alert">
                    <span>"Hapus permanen folder project ini beserta pin Drive terkait? Nomor project tidak akan dipakai ulang."</span>
                    <div class="session-card-actions">
                        <button
                            type="button"
                            class="btn btn-sm"
                            on:click=move |_| confirm_delete_id.set(None)
                        >
                            "Batal"
                        </button>
                        <button
                            type="button"
                            class="btn btn-danger btn-sm"
                            disabled=move || delete_action.pending().get()
                            on:click=move |_| { delete_action.dispatch(pid); }
                        >
                            {move || if delete_action.pending().get() { "Menghapus..." } else { "Ya, Hapus Project" }}
                        </button>
                    </div>
                </div>
            </Show>
        </article>
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn clean_error(err: &ServerFnError) -> String {
    let msg = err.to_string();
    msg.strip_prefix("error running server function: ")
        .unwrap_or(&msg)
        .to_string()
}
