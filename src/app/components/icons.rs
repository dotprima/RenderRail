use leptos::prelude::*;

#[component]
pub fn IconTerminal() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <rect x="2.5" y="3.5" width="15" height="13" rx="2.2" stroke="currentColor" stroke-width="1.5"/>
            <path d="M6.2 8.2L9 10.5L6.2 12.8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
            <path d="M10.8 12.8H13.8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
        </svg>
    }
}

#[component]
pub fn IconQueue() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M3.5 5.5H16.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <path d="M3.5 10H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <path d="M3.5 14.5H9.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <path d="M14.5 11.2L17 13L14.5 14.8V11.2Z" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconProjects() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M2.8 5.4C2.8 4.52 3.52 3.8 4.4 3.8H7.9L9.6 5.6H15.6C16.48 5.6 17.2 6.32 17.2 7.2V14.6C17.2 15.48 16.48 16.2 15.6 16.2H4.4C3.52 16.2 2.8 15.48 2.8 14.6V5.4Z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconDrive() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M5.2 3.5H14.8C15.46 3.5 16 4.04 16 4.7V16.6L10 13.4L4 16.6V4.7C4 4.04 4.54 3.5 5.2 3.5Z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconSettings() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M3.5 6H16.5M3.5 10H16.5M3.5 14H16.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <circle cx="7" cy="6" r="1.7" fill="var(--bg-sidebar)" stroke="currentColor" stroke-width="1.5"/>
            <circle cx="13" cy="10" r="1.7" fill="var(--bg-sidebar)" stroke="currentColor" stroke-width="1.5"/>
            <circle cx="8.5" cy="14" r="1.7" fill="var(--bg-sidebar)" stroke="currentColor" stroke-width="1.5"/>
        </svg>
    }
}

#[component]
pub fn IconSun() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <circle cx="10" cy="10" r="3.4" stroke="currentColor" stroke-width="1.5"/>
            <path d="M10 2.8V4.4M10 15.6V17.2M2.8 10H4.4M15.6 10H17.2M4.9 4.9L6.1 6.1M13.9 13.9L15.1 15.1M15.1 4.9L13.9 6.1M6.1 13.9L4.9 15.1" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
        </svg>
    }
}

#[component]
pub fn IconMoon() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M15.6 12.6A6.4 6.4 0 0 1 7.4 4.4A6.5 6.5 0 1 0 15.6 12.6Z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconLogout() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M8.5 3.5H5.2C4.26 3.5 3.5 4.26 3.5 5.2V14.8C3.5 15.74 4.26 16.5 5.2 16.5H8.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <path d="M12.8 6.8L16.2 10L12.8 13.2M16 10H8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconRefresh() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M16 10A6 6 0 1 1 14.3 5.8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
            <path d="M14.5 3.5V6.3H11.7" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconArrowLeft() -> impl IntoView {
    view! {
        <svg class="rr-icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path d="M12.5 5.5L8 10L12.5 14.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
    }
}

#[component]
pub fn IconBrandMark() -> impl IntoView {
    view! {
        <svg class="rr-brand-mark" viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <rect x="1.5" y="1.5" width="21" height="21" rx="5.5" stroke="currentColor" stroke-opacity="0.24" stroke-width="1.4"/>
            <path d="M6.5 7.5H13.2A3.6 3.6 0 0 1 13.2 14.7H6.5V7.5Z" stroke="var(--accent-text)" stroke-width="1.8" stroke-linejoin="round"/>
            <path d="M12.2 14.7L16.8 18.5" stroke="var(--accent-text)" stroke-width="1.8" stroke-linecap="round"/>
            <circle cx="17.8" cy="7.6" r="1.5" fill="var(--accent-text)"/>
        </svg>
    }
}
