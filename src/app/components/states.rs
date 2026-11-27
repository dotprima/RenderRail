use leptos::prelude::*;

#[component]
pub fn AlertBanner(
    #[prop(into)] message: String,
    #[prop(default = "error")] variant: &'static str,
) -> impl IntoView {
    let cls = match variant {
        "warning" => "alert alert-warning",
        "info" => "alert alert-info",
        "success" => "alert alert-success",
        _ => "alert alert-error",
    };
    view! {
        <div class=cls role="alert">{message}</div>
    }
}

#[component]
pub fn EmptyState(
    #[prop(into)] title: String,
    #[prop(into)] description: String,
) -> impl IntoView {
    view! {
        <div class="empty-state">
            <div class="empty-state-title">{title}</div>
            <p class="empty-state-desc">{description}</p>
        </div>
    }
}

#[component]
pub fn ListSkeleton(#[prop(default = 3)] rows: usize) -> impl IntoView {
    view! {
        <div class="skeleton-stack" aria-busy="true" aria-label="Memuat data">
            {(0..rows).map(|_| view! {
                <div class="skeleton-card">
                    <div class="skeleton-line skeleton-w-40"></div>
                    <div class="skeleton-line skeleton-w-75"></div>
                </div>
            }).collect_view()}
        </div>
    }
}
