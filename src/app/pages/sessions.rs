use leptos::prelude::*;

use crate::app::layout::AppLayout;

#[component]
pub fn SessionsPage() -> impl IntoView {
    view! {
        <AppLayout>
            <div class="page-header">
                <h1 class="page-title">"Sesi"</h1>
            </div>
            <div class="card">
                <p class="muted">
                    "Autentikasi aktif dan koneksi database siap. Manajemen sesi PTY dan streaming real-time akan diaktifkan pada M2."
                </p>
            </div>
        </AppLayout>
    }
}
