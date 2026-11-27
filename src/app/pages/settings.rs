use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use crate::{
    app::{
        components::{agy_card::AgyStatusCard, shell::ThemeToggleButton},
        layout::AppLayout,
        AuthRefresh,
    },
    server_fns::auth::Logout,
};

#[component]
pub fn SettingsPage() -> impl IntoView {
    let logout_action = ServerAction::<Logout>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
    let navigate = use_navigate();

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
                        "Deteksi dan instalasi Antigravity CLI, preferensi tampilan, serta kontrol sesi akun."
                    </p>
                </div>
            </div>

            <div class="settings-stack">
                <AgyStatusCard show_override_editor=true/>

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
            </div>
        </AppLayout>
    }
}
