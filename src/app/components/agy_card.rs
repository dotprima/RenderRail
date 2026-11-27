use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{
    app::components::{
        badges::StatusBadge,
        icons::IconRefresh,
        states::{AlertBanner, ListSkeleton},
    },
    protocol::AgyStatusDto,
    server_fns::{
        sessions::create_session,
        system::{
            cancel_agy_install, get_agy_status, recheck_agy_auth, set_agy_binary_override,
            start_agy_install,
        },
    },
};

#[component]
pub fn AgyStatusCard(
    #[prop(default = false)] compact: bool,
    #[prop(default = false)] show_override_editor: bool,
) -> impl IntoView {
    let refresh_tick = RwSignal::new(0u64);
    let show_confirm = RwSignal::new(false);
    let action_error = RwSignal::new(Option::<String>::None);
    let action_notice = RwSignal::new(Option::<String>::None);
    let override_input = RwSignal::new(String::new());
    let override_initialized = RwSignal::new(false);
    let navigate = use_navigate();

    let status_res = Resource::new(move || refresh_tick.get(), |_| get_agy_status());

    Effect::new(move |_| {
        if let Some(Ok(st)) = status_res.get() {
            if !override_initialized.get_untracked() {
                override_input.set(st.override_path.unwrap_or_default());
                override_initialized.set(true);
            }
        }
    });

    let recheck_action = Action::new(|_: &()| async move { recheck_agy_auth().await });
    let start_install_action = Action::new(|_: &()| async move { start_agy_install().await });
    let cancel_install_action = Action::new(|_: &()| async move { cancel_agy_install().await });
    let save_override_action = Action::new(move |val: &Option<String>| {
        let val = val.clone();
        async move { set_agy_binary_override(val).await }
    });
    let open_login_session_action =
        Action::new(|_: &()| async move { create_session(Some("Login agy".into()), None).await });

    Effect::new(move |_| {
        if let Some(res) = recheck_action.value().get() {
            match res {
                Ok(_) => {
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    let nav_install = navigate.clone();
    Effect::new(move |_| {
        if let Some(res) = start_install_action.value().get() {
            match res {
                Ok(sess) => {
                    show_confirm.set(false);
                    action_error.set(None);
                    refresh_tick.update(|v| *v += 1);
                    nav_install(&format!("/sessions/{}", sess.id), Default::default());
                }
                Err(err) => {
                    show_confirm.set(false);
                    action_error.set(Some(clean_error(&err)));
                }
            }
        }
    });

    Effect::new(move |_| {
        if let Some(res) = cancel_install_action.value().get() {
            match res {
                Ok(()) => {
                    action_error.set(None);
                    action_notice.set(Some("Permintaan pembatalan instalasi dikirim.".into()));
                    refresh_tick.update(|v| *v += 1);
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    Effect::new(move |_| {
        if let Some(res) = save_override_action.value().get() {
            match res {
                Ok(st) => {
                    action_error.set(None);
                    override_input.set(st.override_path.unwrap_or_default());
                    action_notice.set(Some(
                        "Path binary agy diperbarui dan langsung aktif tanpa restart server."
                            .into(),
                    ));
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
        if let Some(res) = open_login_session_action.value().get() {
            match res {
                Ok(sess) => {
                    navigate(&format!("/sessions/{}", sess.id), Default::default());
                }
                Err(err) => action_error.set(Some(clean_error(&err))),
            }
        }
    });

    view! {
        <section class=if compact { "card agy-card agy-card-compact" } else { "card agy-card" }>
            <Suspense fallback=|| view! { <ListSkeleton rows=1/> }>
                {move || match status_res.get() {
                    Some(Ok(st)) => render_card_body(
                        st,
                        compact,
                        show_override_editor,
                        show_confirm,
                        action_error,
                        action_notice,
                        override_input,
                        refresh_tick,
                        recheck_action,
                        start_install_action,
                        cancel_install_action,
                        save_override_action,
                        open_login_session_action,
                    ).into_any(),
                    Some(Err(err)) => view! {
                        <AlertBanner message=clean_error(&err) variant="error"/>
                    }.into_any(),
                    None => view! { <ListSkeleton rows=1/> }.into_any(),
                }}
            </Suspense>
        </section>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_card_body(
    st: AgyStatusDto,
    compact: bool,
    show_override_editor: bool,
    show_confirm: RwSignal<bool>,
    action_error: RwSignal<Option<String>>,
    action_notice: RwSignal<Option<String>>,
    override_input: RwSignal<String>,
    refresh_tick: RwSignal<u64>,
    recheck_action: Action<(), Result<crate::protocol::SystemStatusDto, ServerFnError>>,
    start_install_action: Action<(), Result<crate::protocol::SessionDto, ServerFnError>>,
    cancel_install_action: Action<(), Result<(), ServerFnError>>,
    save_override_action: Action<Option<String>, Result<AgyStatusDto, ServerFnError>>,
    open_login_session_action: Action<(), Result<crate::protocol::SessionDto, ServerFnError>>,
) -> impl IntoView {
    let title_text = if st.installed {
        match st.version.as_deref() {
            Some(ver) => format!("agy terpasang ({ver})"),
            None => "agy terpasang".to_string(),
        }
    } else {
        "agy tidak ditemukan".to_string()
    };

    let status_badge_label = if st.installed && st.auth_ready {
        "SIAP".to_string()
    } else if st.installed {
        "PERLU AKSI".to_string()
    } else {
        "FAILED".to_string()
    };

    let display_cmd = if st.install_shell == "powershell" {
        format!("powershell -NoProfile -Command \"{}\"", st.install_command)
    } else if st.install_shell == "cmd" {
        format!("cmd /C \"{}\"", st.install_command)
    } else {
        format!("sh -c '{}'", st.install_command)
    };

    let need_login = st.installed && !st.auth_ready;
    let install_in_progress = st.install_in_progress;
    let active_sid = st.active_install_session_id.clone();
    let running_as_root = st.running_as_root;
    let timeout_secs = st.install_timeout_secs;

    view! {
        <div class="agy-card-inner">
            <div class="agy-card-head">
                <div class="agy-card-title-block">
                    <div class="session-card-title-row">
                        <h2 class="settings-card-title">{title_text}</h2>
                        <StatusBadge status=Signal::derive(move || status_badge_label.clone())/>
                        <span class="badge badge-kind">{st.server_os.clone()}</span>
                        {running_as_root.then(|| view! {
                            <span class="badge badge-danger">"Berjalan sebagai root"</span>
                        })}
                    </div>
                    <div class="muted mono agy-binary-path">{st.binary_path.clone()}</div>
                </div>

                <div class="session-card-actions">
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=move || recheck_action.pending().get()
                        on:click=move |_| {
                            recheck_action.dispatch(());
                            refresh_tick.update(|v| *v += 1);
                        }
                    >
                        <IconRefresh/>
                        <span>{move || if recheck_action.pending().get() { "Memeriksa..." } else { "Cek Ulang" }}</span>
                    </button>

                    {need_login.then(move || view! {
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=move || open_login_session_action.pending().get()
                            on:click=move |_| { open_login_session_action.dispatch(()); }
                        >
                            "Buka sesi untuk login"
                        </button>
                    })}

                    {if install_in_progress {
                        let href = active_sid
                            .as_deref()
                            .map(|id| format!("/sessions/{id}"))
                            .unwrap_or_else(|| "/sessions".to_string());
                        view! {
                            <A href=href attr:class="btn btn-primary btn-sm">"Output Instalasi"</A>
                            <button
                                type="button"
                                class="btn btn-danger btn-sm"
                                disabled=move || cancel_install_action.pending().get()
                                on:click=move |_| { cancel_install_action.dispatch(()); }
                            >
                                "Batal"
                            </button>
                        }.into_any()
                    } else {
                        view! {
                            <button
                                type="button"
                                class=if st.installed { "btn btn-sm" } else { "btn btn-primary btn-sm" }
                                on:click=move |_| show_confirm.set(true)
                            >
                                {if st.installed { "Install Ulang agy" } else { "Install agy" }}
                            </button>
                        }.into_any()
                    }}
                </div>
            </div>

            {move || action_error.get().map(|msg| view! {
                <AlertBanner message=msg variant="error"/>
            })}
            {move || action_notice.get().map(|msg| view! {
                <AlertBanner message=msg variant="success"/>
            })}

            {running_as_root.then(|| view! {
                <AlertBanner
                    message="Peringatan: server RenderRail sedang berjalan sebagai root. Jalankan sebagai user non-root sebelum menjalankan skrip instalasi."
                    variant="warning"
                />
            })}

            {(!st.auth_ready).then(|| {
                let msg = st.auth_message.clone().unwrap_or_else(|| {
                    "agy belum siap. Antrean job ditahan sampai agy terpasang dan login aktif.".into()
                });
                view! { <AlertBanner message=msg variant="warning"/> }
            })}

            {st.last_install_result.clone().map(|outcome| {
                let variant = if outcome.success { "success" } else { "error" };
                let log_href = format!("/sessions/{}", outcome.session_id);
                let show_login_btn = outcome.success;
                view! {
                    <div class=format!("alert alert-{variant} agy-outcome-box") role="status">
                        <div class="agy-outcome-text">{outcome.message}</div>
                        <div class="session-card-actions">
                            <A href=log_href attr:class="btn btn-sm">"Lihat Log"</A>
                            {show_login_btn.then(move || view! {
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    disabled=move || open_login_session_action.pending().get()
                                    on:click=move |_| { open_login_session_action.dispatch(()); }
                                >
                                    "Buka sesi untuk login"
                                </button>
                            })}
                        </div>
                    </div>
                }
            })}

            {(!compact && show_override_editor).then(move || view! {
                <form
                    class="agy-override-form"
                    on:submit=move |ev: leptos::ev::SubmitEvent| {
                        ev.prevent_default();
                        let val = override_input.get().trim().to_string();
                        let opt = if val.is_empty() { None } else { Some(val) };
                        save_override_action.dispatch(opt);
                    }
                >
                    <label class="form-label" for="agy-binary-override">
                        "Override Path Binary agy (opsional, disimpan di app_settings)"
                    </label>
                    <div class="agy-override-row">
                        <input
                            id="agy-binary-override"
                            type="text"
                            class="input input-sm mono"
                            placeholder="Kosong = pakai agy.binary dari config.toml"
                            prop:value=move || override_input.get()
                            on:input=move |ev| override_input.set(event_target_value(&ev))
                        />
                        <button
                            type="submit"
                            class="btn btn-sm"
                            disabled=move || save_override_action.pending().get()
                        >
                            "Simpan Path"
                        </button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=move || save_override_action.pending().get()
                            on:click=move |_| {
                                override_input.set(String::new());
                                save_override_action.dispatch(None);
                            }
                        >
                            "Reset"
                        </button>
                    </div>
                </form>
            })}
        </div>

        <Show when=move || show_confirm.get()>
            <div class="modal-backdrop" role="presentation" on:click=move |_| show_confirm.set(false)>
                <div
                    class="modal-card"
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby="install-agy-title"
                    on:click=move |ev| ev.stop_propagation()
                >
                    <h2 id="install-agy-title" class="modal-title">"Konfirmasi Instalasi agy"</h2>
                    <p class="modal-desc">
                        "Perintah berikut berasal dari konfigurasi [agy.install] server dan akan mengunduh serta menjalankan skrip dari internet menggunakan hak akses user aplikasi (tanpa sudo)."
                    </p>
                    <pre class="code-block">{display_cmd.clone()}</pre>
                    <p class="muted tabular">
                        {format!("Timeout maksimum: {} detik. Output instalasi akan tampil live di terminal xterm.", timeout_secs)}
                    </p>
                    {running_as_root.then(|| view! {
                        <AlertBanner
                            message="PERINGATAN KERAS: aplikasi sedang berjalan sebagai root! Menjalankan skrip instalasi sebagai root sangat berisiko."
                            variant="error"
                        />
                    })}
                    <div class="modal-actions">
                        <button
                            type="button"
                            class="btn btn-sm"
                            on:click=move |_| show_confirm.set(false)
                        >
                            "Batal"
                        </button>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=move || start_install_action.pending().get()
                            on:click=move |_| { start_install_action.dispatch(()); }
                        >
                            {move || if start_install_action.pending().get() {
                                "Memulai..."
                            } else {
                                "Jalankan Instalasi"
                            }}
                        </button>
                    </div>
                </div>
            </div>
        </Show>
    }
}

fn clean_error(err: &ServerFnError) -> String {
    let msg = err.to_string();
    msg.strip_prefix("error running server function: ")
        .unwrap_or(&msg)
        .to_string()
}
