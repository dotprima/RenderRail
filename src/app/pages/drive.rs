use leptos::prelude::*;

use crate::app::{components::states::EmptyState, layout::AppLayout};

#[component]
pub fn DrivePage() -> impl IntoView {
    view! {
        <AppLayout page_title="Drive">
            <div class="page-header">
                <div>
                    <h1 class="page-title">"Drive"</h1>
                    <p class="page-subtitle">
                        "Pin referensi path file dan folder langsung dari workspace project tanpa menyalin file."
                    </p>
                </div>
            </div>

            <EmptyState
                title="Drive diaktifkan pada V2-M5"
                description="Pin file atau folder dari panel Files pada halaman sesi agar dapat dibuka langsung dalam kondisi terbaru."
            />
        </AppLayout>
    }
}
