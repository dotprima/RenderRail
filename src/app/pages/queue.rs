use leptos::prelude::*;
use leptos_router::components::A;

use crate::{
    app::{
        components::{
            badges::{PermissionWarningBadge, StatusBadge},
            icons::IconRefresh,
            states::{AlertBanner, EmptyState, ListSkeleton},
        },
        layout::AppLayout,
    },
    protocol::JobDto,
    server_fns::{
        jobs::{cancel_job, create_job, list_jobs, retry_job},
        projects::list_projects,
        system::get_system_status,
    },
};

#[component]
pub fn QueuePage() -> impl IntoView {
    let status_filter = RwSignal::new(String::from("ALL"));
    let refresh_tick = RwSignal::new(0u64);
    let prompt_input = RwSignal::new(String::new());
    let name_input = RwSignal::new(String::new());
    let selected_project = RwSignal::new(String::new());
    let max_attempts_input = RwSignal::new(String::from("3"));
    let auto_pin_output = RwSignal::new(false);
    let action_error = RwSignal::new(Option::<String>::None);

    let system_res = Resource::new(|| (), |_| get_system_status());
    let projects_res = Resource::new(move || refresh_tick.get(), |_| list_projects());

    let jobs_res = Resource::new(
        move || (status_filter.get(), refresh_tick.get()),
        |(filter, _)| async move {
            let opt = if filter == "ALL" { None } else { Some(filter) };
            list_jobs(opt).await
        },
    );

    // Polling ringan tiap 3 detik saat halaman antrean terbuka agar status PROCESSING/PENDING live.
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::{closure::Closure, JsCast};

        let timer_handle: StoredValue<Option<i32>, LocalStorage> = StoredValue::new_local(None);
        let cb_holder: StoredValue<Option<Closure<dyn FnMut()>>, LocalStorage> =
            StoredValue::new_local(None);

        Effect::new(move |_| {
            let cb = Closure::<dyn FnMut()>::new(move || {
                refresh_tick.update(|v| *v += 1);
            });
            if let Some(win) = web_sys::window() {
                if let Ok(id) = win.set_interval_with_callback_and_timeout_and_arguments_0(
                    cb.as_ref().unchecked_ref(),
                    3000,
                ) {
                    timer_handle.set_value(Some(id));
                }
            }
            cb_holder.set_value(Some(cb));
        });

        on_cleanup(move || {
            timer_handle.with_value(|h| {
                if let Some(id) = *h {
                    if let Some(win) = web_sys::window() {
                        win.clear_interval_with_handle(id);
                    }
                }
            });
            cb_holder.set_value(None);
        });
    }

    let create_action = Action::new(
        move |(prompt, name, project_id, max_attempts, auto_pin): &(
            String,
            Option<String>,
            Option<u64>,
            Option<u32>,
            bool,
        )| {
            let prompt = prompt.clone();
            let name = name.clone();
            let project_id = *project_id;
            let max_attempts = *max_attempts;
            let auto_pin = *auto_pin;
            async move { create_job(prompt, name, project_id, max_attempts, Some(auto_pin)).await }
        },
    );

    let cancel_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { cancel_job(id).await }
    });

    let retry_action = Action::new(move |id: &String| {
        let id = id.clone();
        async move { retry_job(id).await }
    });

    Effect::new(move |_| {
        if let Some(result) = create_action.value().get() {
            match result {
                Ok(_) => {
                    action_error.set(None);
                    prompt_input.set(String::new());
                    name_input.set(String::new());
                    selected_project.set(String::new());
                    auto_pin_output.set(false);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    Effect::new(move |_| {
        if let Some(result) = cancel_action.value().get() {
            match result {
                Ok(()) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    Effect::new(move |_| {
        if let Some(result) = retry_action.value().get() {
            match result {
                Ok(()) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    let on_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let prompt = prompt_input.get().trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let name = {
            let n = name_input.get().trim().to_string();
            if n.is_empty() { None } else { Some(n) }
        };
        let project_id = selected_project.get().trim().parse::<u64>().ok();
        let max_att = max_attempts_input.get().trim().parse::<u32>().ok();
        let auto_pin = auto_pin_output.get();
        create_action.dispatch((prompt, name, project_id, max_att, auto_pin));
    };

    view! {
        <AppLayout page_title="Antrean">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Antrean Job"</h1>
                    <p class="page-subtitle">
                        "Setiap job dijalankan sebagai proses agy headless di folder project-N masing-masing."
                    </p>
                </div>
                <Suspense fallback=|| ()>
                    {move || match system_res.get() {
                        Some(Ok(st)) if st.job_full_permission => view! {
                            <PermissionWarningBadge/>
                        }.into_any(),
                        _ => ().into_any(),
                    }}
                </Suspense>
            </div>

            {move || action_error.get().map(|msg| view! {
                <AlertBanner message=msg variant="error"/>
            })}

            <form class="card job-form" on:submit=on_submit>
                <div class="job-meta-row">
                    <div class="form-group">
                        <label class="form-label" for="job-name">"Nama Project (opsional)"</label>
                        <input
                            id="job-name"
                            type="text"
                            class="input"
                            placeholder="Kosong = project-N"
                            prop:value=move || name_input.get()
                            on:input=move |ev| name_input.set(event_target_value(&ev))
                            maxlength="255"
                        />
                    </div>
                    <div class="form-group">
                        <label class="form-label" for="job-project">"Workspace Project"</label>
                        <select
                            id="job-project"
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
                </div>

                <div class="form-group">
                    <label class="form-label" for="job-prompt">"Prompt Video / Workflow"</label>
                    <textarea
                        id="job-prompt"
                        class="textarea"
                        rows="3"
                        placeholder="Masukkan instruksi pembuatan video untuk agy..."
                        prop:value=move || prompt_input.get()
                        on:input=move |ev| prompt_input.set(event_target_value(&ev))
                        required
                    />
                </div>
                <div class="job-form-footer">
                    <div class="job-form-options">
                        <div class="attempts-field">
                            <label class="form-label" for="job-attempts">"Maks. percobaan"</label>
                            <input
                                id="job-attempts"
                                type="number"
                                min="1"
                                max="10"
                                class="input input-sm tabular"
                                prop:value=move || max_attempts_input.get()
                                on:input=move |ev| max_attempts_input.set(event_target_value(&ev))
                            />
                        </div>
                        <label class="checkbox-field" for="job-auto-pin">
                            <input
                                id="job-auto-pin"
                                type="checkbox"
                                prop:checked=move || auto_pin_output.get()
                                on:change=move |ev| auto_pin_output.set(event_target_checked(&ev))
                            />
                            <span>"Auto-pin output ke Drive"</span>
                        </label>
                    </div>
                    <button
                        type="submit"
                        class="btn btn-primary"
                        disabled=move || create_action.pending().get()
                    >
                        {move || if create_action.pending().get() { "Menambahkan..." } else { "Tambah ke Antrean" }}
                    </button>
                </div>
            </form>

            <div class="filter-bar">
                {["ALL", "PENDING", "PROCESSING", "COMPLETED", "FAILED", "CANCELLED"].into_iter().map(|st| {
                    let label = if st == "ALL" { "Semua" } else { st };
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
                {move || match jobs_res.get() {
                    Some(Ok(list)) if list.is_empty() => view! {
                        <EmptyState
                            title="Antrean kosong"
                            description="Belum ada job untuk filter status ini. Tambahkan prompt baru di atas untuk memulai pemrosesan."
                        />
                    }.into_any(),
                    Some(Ok(list)) => view! {
                        <div class="job-list">
                            {list.into_iter().map(|j| render_job_card(j, cancel_action, retry_action)).collect_view()}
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

fn render_job_card(
    job: JobDto,
    cancel_action: Action<String, Result<(), ServerFnError>>,
    retry_action: Action<String, Result<(), ServerFnError>>,
) -> impl IntoView {
    let status_val = job.status.clone();
    let can_cancel = matches!(job.status.as_str(), "PENDING" | "PROCESSING");
    let can_retry = matches!(job.status.as_str(), "FAILED" | "CANCELLED");
    let can_download = job.status == "COMPLETED" && job.has_output && job.project_id.is_some();

    let duration_label = job.duration_secs.map(format_duration);
    let download_href = format!("/api/jobs/{}/download", job.id);
    let download_label = job
        .output_filename
        .as_deref()
        .map(|n| format!("Unduh ({n})"))
        .unwrap_or_else(|| "Unduh Hasil".to_string());

    let cancel_id = job.id.clone();
    let retry_id = job.id.clone();
    let log_href = job.session_id.as_ref().map(|sid| format!("/sessions/{sid}"));

    let project_badge = match (&job.project_id, &job.project_dir_name) {
        (Some(_), Some(dir)) => view! {
            <span class="badge badge-project">{dir.clone()}</span>
        }
        .into_any(),
        _ => view! {
            <span class="badge badge-muted">"project dihapus"</span>
        }
        .into_any(),
    };

    view! {
        <article class="card job-card">
            <div class="job-card-top">
                <div class="job-badges">
                    <StatusBadge status=Signal::derive(move || status_val.clone())/>
                    {project_badge}
                    <span class="badge badge-kind tabular">
                        {format!("Percobaan {}/{}", job.attempts, job.max_attempts)}
                    </span>
                    {job.auto_pin_output.then(|| view! {
                        <span class="badge badge-project">"Auto-pin"</span>
                    })}
                    {duration_label.map(|d| view! { <span class="muted tabular">{d}</span> })}
                </div>
                <span class="muted session-meta tabular">{job.created_at} " UTC"</span>
            </div>

            <p class="job-prompt">{job.prompt}</p>

            {job.error.map(|err| view! {
                <div class="job-error">{err}</div>
            })}

            <div class="job-card-actions">
                {log_href.map(|href| view! {
                    <A href=href attr:class="btn btn-sm">"Lihat Log"</A>
                })}
                {can_download.then(move || view! {
                    <a href=download_href class="btn btn-primary btn-sm" target="_blank" rel="noopener">
                        {download_label}
                    </a>
                })}
                {can_retry.then(move || view! {
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=move || retry_action.pending().get()
                        on:click=move |_| { retry_action.dispatch(retry_id.clone()); }
                    >
                        "Ulangi"
                    </button>
                })}
                {can_cancel.then(move || view! {
                    <button
                        type="button"
                        class="btn btn-danger btn-sm"
                        disabled=move || cancel_action.pending().get()
                        on:click=move |_| { cancel_action.dispatch(cancel_id.clone()); }
                    >
                        "Batalkan"
                    </button>
                })}
            </div>
        </article>
    }
}

fn format_duration(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}d")
    } else if secs < 3600 {
        format!("{}m {}d", secs / 60, secs % 60)
    } else {
        format!("{}j {}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn clean_error(err: &ServerFnError) -> String {
    let msg = err.to_string();
    msg.strip_prefix("error running server function: ")
        .unwrap_or(&msg)
        .to_string()
}
