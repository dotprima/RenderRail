use leptos::prelude::*;

pub fn status_badge_class(status: &str) -> &'static str {
    match status {
        "OPEN" | "COMPLETED" | "SIAP" => "badge badge-success",
        "PROCESSING" => "badge badge-processing",
        "PENDING" | "PERLU AKSI" => "badge badge-pending",
        "FAILED" | "DISCONNECTED" => "badge badge-danger",
        "CANCELLED" | "CLOSED" => "badge badge-muted",
        _ => "badge badge-muted",
    }
}

pub fn status_has_pulse(status: &str) -> bool {
    matches!(status, "OPEN" | "PROCESSING")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_and_session_statuses_map_consistently() {
        assert_eq!(status_badge_class("OPEN"), "badge badge-success");
        assert_eq!(status_badge_class("COMPLETED"), "badge badge-success");
        assert_eq!(status_badge_class("PROCESSING"), "badge badge-processing");
        assert_eq!(status_badge_class("PENDING"), "badge badge-pending");
        assert_eq!(status_badge_class("FAILED"), "badge badge-danger");
        assert_eq!(status_badge_class("DISCONNECTED"), "badge badge-danger");
        assert_eq!(status_badge_class("CANCELLED"), "badge badge-muted");
        assert_eq!(status_badge_class("CLOSED"), "badge badge-muted");
        assert!(status_has_pulse("PROCESSING"));
        assert!(!status_has_pulse("PENDING"));
    }
}

#[component]
pub fn StatusBadge(#[prop(into)] status: Signal<String>) -> impl IntoView {
    view! {
        <span class=move || status_badge_class(&status.get())>
            <span class=move || {
                if status_has_pulse(&status.get()) {
                    "badge-dot badge-dot-pulse"
                } else {
                    "badge-dot"
                }
            }></span>
            <span>{move || status.get()}</span>
        </span>
    }
}

#[component]
pub fn KindBadge(#[prop(into)] kind: String) -> impl IntoView {
    let class_name = match kind.as_str() {
        "JOB" => "badge badge-kind badge-kind-job",
        "INSTALL" => "badge badge-kind badge-kind-install",
        _ => "badge badge-kind",
    };
    view! {
        <span class=class_name>{kind}</span>
    }
}

#[component]
pub fn PermissionWarningBadge() -> impl IntoView {
    view! {
        <span
            class="badge badge-warn-outline"
            title="Proses agy dijalankan dengan flag --dangerously-skip-permissions sesuai config"
        >
            "Mode izin penuh"
        </span>
    }
}
