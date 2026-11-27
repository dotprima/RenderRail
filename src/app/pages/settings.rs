use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use crate::{
    app::{
        components::{
            badges::StatusBadge,
            shell::ThemeToggleButton,
            states::ListSkeleton,
        },
        layout::AppLayout,
        AuthRefresh,
    },
    server_fns::{
        auth::Logout,
        system::{get_system_status, recheck_agy_auth},
    },
};

#[component]
pub fn SettingsPage() -> impl IntoView {
    let status_tick = RwSignal::new(0u64);
    let system_status = Resource::new(move || status_tick.get(), |_| get_system_status());
    let recheck_action = Action::new(|_: &()| async move { recheck_agy_auth().await });
    let logout_action = ServerAction::<Logout>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
    let navigate = use_navigate();

    Effect::new(move |_| {
        if recheck_action.value().get().is_some() {
            status_tick.update(|v| *v += 1);
        }
    });

    Effect::new(move |_| {
        if let Some(Ok(())) = logout_action.value().get() {
            auth_refresh.0.update(|v| *v += 1);
            navigate("/login", Default::default());
        }
    });

    view! {
        <AppLayout page_title="Settings">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Settings"</h1>
                    <p class="page-subtitle">
                        "Preferensi tampilan, status Antigravity CLI, dan kontrol sesi akun."
                    </p>
                </div>
            </div>

            <div class="settings-grid">
                <section class="card">
                    <div class="settings-card-head">
                        <h2 class="settings-card-title">"Tampilan"</h2>
                    </div>
                    <p class="muted">"Pilih tema gelap atau terang. Preferensi disimpan lokal di browser ini."</p>
                    <div class="settings-row">
                        <span class="form-label">"Tema antarmuka"</span>
                        <div class="settings-theme-wrap">
                            <ThemeToggleButton/>
                        </div>
                    </div>
                </section>

                <section class="card">
                    <div class="settings-card-head">
                        <h2 class="settings-card-title">"Antigravity CLI (agy)"</h2>
                    </div>
                    <Suspense fallback=|| view! { <ListSkeleton rows=1/> }>
                        {move || match system_status.get() {
                            Some(Ok(st)) => {
                                let label = if st.agy_ready { "SIAP" } else { "PERLU AKSI" };
                                let detail = st.agy_message.unwrap_or_else(|| {
                                    if st.agy_ready {
                                        "agy siap menjalankan sesi dan antrean job.".to_string()
                                    } else {
                                        "agy belum terautentikasi atau belum terdeteksi.".to_string()
                                    }
                                });
                                view! {
                                    <div class="settings-status-body">
                                        <div>
                                            <StatusBadge status=Signal::derive(move || label.to_string())/>
                                        </div>
                                        <p class="muted settings-note">{detail}</p>
                                        <div class="settings-row">
                                            <span class="muted">"Instalasi 1-klik aktif di V2-M3."</span>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=move || recheck_action.pending().get()
                                                on:click=move |_| { recheck_action.dispatch(()); }
                                            >
                                                {move || if recheck_action.pending().get() { "Memeriksa..." } else { "Cek Ulang" }}
                                            </button>
                                        </div>
                                    </div>
                                }.into_any()
                            }
                            _ => view! { <p class="muted">"Gagal memuat status agy."</p> }.into_any(),
                        }}
                    </Suspense>
                </section>

                <section class="card">
                    <div class="settings-card-head">
                        <h2 class="settings-card-title">"Akun & Sesi Browser"</h2>
                    </div>
                    <p class="muted">"Keluar dari browser ini tanpa mematikan sesi PTY yang sedang berjalan di server."</p>
                    <div class="settings-row">
                        <span class="muted">"Autentikasi single-user cookie"</span>
                        <ActionForm action=logout_action>
                            <button
                                type="submit"
                                class="btn btn-danger btn-sm"
                                disabled=move || logout_action.pending().get()
                            >
                                {move || if logout_action.pending().get() { "Keluar..." } else { "Keluar" }}
                            </button>
                        </ActionForm>
                    </div>
                </section>
            </div>
        </AppLayout>
    }
}
