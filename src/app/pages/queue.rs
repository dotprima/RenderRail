use leptos::prelude::*;

use crate::app::layout::AppLayout;

#[component]
pub fn QueuePage() -> impl IntoView {
    view! {
        <AppLayout>
            <div class="page-header">
                <h1 class="page-title">"Antrean Job"</h1>
            </div>
            <div class="card">
                <p class="muted">
                    "Skema tabel antrean sudah termigrasi. Worker antrean agy headless dan daftar job akan diaktifkan pada M3."
                </p>
            </div>
        </AppLayout>
    }
}
