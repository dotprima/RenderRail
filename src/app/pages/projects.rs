use leptos::prelude::*;

use crate::app::{components::states::EmptyState, layout::AppLayout};

#[component]
pub fn ProjectsPage() -> impl IntoView {
    view! {
        <AppLayout page_title="Projects">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Projects"</h1>
                    <p class="page-subtitle">
                        "Daftar workspace project terisolasi (project-N) beserta ukuran disk, jumlah file, dan sesi/job terkait."
                    </p>
                </div>
            </div>

            <EmptyState
                title="Workspace project diaktifkan pada V2-M2"
                description="Setelah migrasi project aktif, setiap sesi baru dan job antrean otomatis berjalan pada folder project-N masing-masing."
            />
        </AppLayout>
    }
}
