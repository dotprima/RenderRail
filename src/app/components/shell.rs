use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{
    app::{
        components::icons::{
            IconBrandMark, IconDrive, IconLogout, IconMoon, IconProjects, IconQueue, IconSettings,
            IconSun, IconTerminal,
        },
        AuthRefresh,
    },
    server_fns::{
        auth::Logout,
        system::{get_system_status, recheck_agy_auth},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HeaderConnTone {
    Ok,
    Warn,
    Err,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HeaderConnBadge {
    pub label: String,
    pub tone: HeaderConnTone,
}

#[derive(Clone, Copy)]
pub struct ShellConnectionContext(pub RwSignal<Option<HeaderConnBadge>>);

#[cfg(feature = "hydrate")]
mod theme_ffi {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "RenderRailTheme"], js_name = get)]
        pub fn get_theme() -> String;

        #[wasm_bindgen(js_namespace = ["window", "RenderRailTheme"], js_name = toggle)]
        pub fn toggle_theme() -> String;
    }
}

#[component]
pub fn ThemeToggleButton(#[prop(default = false)] compact: bool) -> impl IntoView {
    let theme = RwSignal::new(String::from("dark"));

    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::{closure::Closure, JsCast};

        let listener_sv: StoredValue<Option<Closure<dyn FnMut(web_sys::Event)>>, LocalStorage> =
            StoredValue::new_local(None);

        Effect::new(move |_| {
            theme.set(theme_ffi::get_theme());
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
                theme.set(theme_ffi::get_theme());
            });
            if let Some(win) = web_sys::window() {
                let _ = win.add_event_listener_with_callback(
                    "renderrail-theme-change",
                    cb.as_ref().unchecked_ref(),
                );
            }
            listener_sv.set_value(Some(cb));
        });

        on_cleanup(move || {
            listener_sv.with_value(|slot| {
                if let Some(cb) = slot.as_ref() {
                    if let Some(win) = web_sys::window() {
                        let _ = win.remove_event_listener_with_callback(
                            "renderrail-theme-change",
                            cb.as_ref().unchecked_ref(),
                        );
                    }
                }
            });
            listener_sv.set_value(None);
        });
    }

    let on_toggle = move |_| {
        #[cfg(feature = "hydrate")]
        {
            let next = theme_ffi::toggle_theme();
            theme.set(next);
        }
        #[cfg(not(feature = "hydrate"))]
        {
            theme.update(|t| {
                *t = if t == "dark" {
                    "light".into()
                } else {
                    "dark".into()
                };
            });
        }
    };

    let aria_label = move || {
        if theme.get() == "light" {
            "Ganti ke tema gelap"
        } else {
            "Ganti ke tema terang"
        }
    };

    view! {
        <button
            type="button"
            class=if compact { "icon-btn" } else { "sidebar-action-btn" }
            aria-label=aria_label
            title=aria_label
            on:click=on_toggle
        >
            <Show
                when=move || theme.get() == "light"
                fallback=|| view! { <IconSun/> }
            >
                <IconMoon/>
            </Show>
            {(!compact).then(move || view! {
                <span>{move || if theme.get() == "light" { "Tema Gelap" } else { "Tema Terang" }}</span>
            })}
        </button>
    }
}

#[component]
pub fn AppLayout(
    #[prop(optional, into)] page_title: Option<String>,
    #[prop(default = false)] full_bleed: bool,
    children: Children,
) -> impl IntoView {
    let logout_action = ServerAction::<Logout>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
    let conn_ctx = use_context::<ShellConnectionContext>();
    let navigate = use_navigate();
    let status_tick = RwSignal::new(0u64);

    let system_status = Resource::new(move || status_tick.get(), |_| get_system_status());
    let recheck_action = Action::new(|_: &()| async move { recheck_agy_auth().await });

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

    let header_title = page_title.unwrap_or_else(|| "Workspace".to_string());

    view! {
        <div class="rr-shell">
            <a href="#main-content" class="skip-link">"Lewati ke konten utama"</a>

            <aside class="rr-sidebar" aria-label="Navigasi utama">
                <div class="rr-sidebar-head">
                    <A href="/sessions" attr:class="rr-brand">
                        <IconBrandMark/>
                        <span class="rr-brand-text">"RenderRail"</span>
                    </A>
                </div>

                <nav class="rr-sidebar-nav">
                    <A href="/sessions" attr:class="rr-nav-item">
                        <IconTerminal/>
                        <span>"Sesi"</span>
                    </A>
                    <A href="/queue" attr:class="rr-nav-item">
                        <IconQueue/>
                        <span>"Antrean"</span>
                    </A>
                    <A href="/projects" attr:class="rr-nav-item">
                        <IconProjects/>
                        <span>"Projects"</span>
                    </A>
                    <A href="/drive" attr:class="rr-nav-item">
                        <IconDrive/>
                        <span>"Drive"</span>
                    </A>
                    <A href="/settings" attr:class="rr-nav-item">
                        <IconSettings/>
                        <span>"Settings"</span>
                    </A>
                </nav>

                <div class="rr-sidebar-foot">
                    <ThemeToggleButton/>
                    <ActionForm action=logout_action>
                        <button
                            type="submit"
                            class="sidebar-action-btn sidebar-logout-btn"
                            disabled=move || logout_action.pending().get()
                        >
                            <IconLogout/>
                            <span>{move || if logout_action.pending().get() { "Keluar..." } else { "Keluar" }}</span>
                        </button>
                    </ActionForm>
                </div>
            </aside>

            <div class="rr-viewport">
                <header class="rr-topbar">
                    <div class="rr-topbar-left">
                        <A href="/sessions" attr:class="rr-brand rr-mobile-brand">
                            <IconBrandMark/>
                            <span class="rr-brand-text">"RenderRail"</span>
                        </A>
                        <span class="rr-topbar-title">{header_title}</span>
                    </div>

                    <div class="rr-topbar-right">
                        <Suspense fallback=|| view! {
                            <span class="status-pill status-pill-muted">"agy: ..."</span>
                        }>
                            {move || match system_status.get() {
                                Some(Ok(st)) if st.agy_ready => view! {
                                    <A href="/settings" attr:class="status-pill status-pill-ok" attr:title="Status Antigravity CLI">
                                        <span class="status-dot"></span>
                                        <span>"agy siap"</span>
                                    </A>
                                }.into_any(),
                                Some(Ok(_)) => view! {
                                    <A href="/settings" attr:class="status-pill status-pill-warn" attr:title="agy memerlukan login atau konfigurasi">
                                        <span class="status-dot"></span>
                                        <span>"agy perlu aksi"</span>
                                    </A>
                                }.into_any(),
                                Some(Err(_)) => view! {
                                    <span class="status-pill status-pill-err">
                                        <span class="status-dot"></span>
                                        <span>"agy error"</span>
                                    </span>
                                }.into_any(),
                                None => view! {
                                    <span class="status-pill status-pill-muted">"agy: ..."</span>
                                }.into_any(),
                            }}
                        </Suspense>

                        {move || {
                            let custom = conn_ctx.and_then(|c| c.0.get());
                            let (label, tone_cls) = match custom {
                                Some(b) => {
                                    let cls = match b.tone {
                                        HeaderConnTone::Ok => "status-pill status-pill-ok",
                                        HeaderConnTone::Warn => "status-pill status-pill-warn",
                                        HeaderConnTone::Err => "status-pill status-pill-err",
                                    };
                                    (b.label, cls)
                                }
                                None => match system_status.get() {
                                    Some(Err(_)) => ("Terputus".to_string(), "status-pill status-pill-err"),
                                    _ => ("Server aktif".to_string(), "status-pill status-pill-ok"),
                                },
                            };
                            view! {
                                <span class=tone_cls>
                                    <span class="status-dot"></span>
                                    <span>{label}</span>
                                </span>
                            }
                        }}

                        <div class="rr-mobile-controls">
                            <ThemeToggleButton compact=true/>
                        </div>
                    </div>
                </header>

                <Suspense fallback=|| ()>
                    {move || match system_status.get() {
                        Some(Ok(st)) if !st.agy_ready => {
                            let msg = st.agy_message.unwrap_or_else(|| {
                                "agy belum terautentikasi. Antrean job ditahan sementara.".into()
                            });
                            view! {
                                <div class="system-banner" role="alert">
                                    <div class="system-banner-inner">
                                        <span>{msg}</span>
                                        <button
                                            type="button"
                                            class="btn btn-sm"
                                            disabled=move || recheck_action.pending().get()
                                            on:click=move |_| { recheck_action.dispatch(()); }
                                        >
                                            {move || if recheck_action.pending().get() {
                                                "Memeriksa..."
                                            } else {
                                                "Cek Ulang"
                                            }}
                                        </button>
                                    </div>
                                </div>
                            }.into_any()
                        }
                        _ => ().into_any(),
                    }}
                </Suspense>

                <main
                    id="main-content"
                    class=if full_bleed {
                        "rr-main rr-main-full"
                    } else {
                        "rr-main"
                    }
                >
                    {children()}
                </main>
            </div>

            <nav class="rr-bottom-nav" aria-label="Navigasi mobile">
                <A href="/sessions" attr:class="rr-bottom-item">
                    <IconTerminal/>
                    <span>"Sesi"</span>
                </A>
                <A href="/queue" attr:class="rr-bottom-item">
                    <IconQueue/>
                    <span>"Antrean"</span>
                </A>
                <A href="/projects" attr:class="rr-bottom-item">
                    <IconProjects/>
                    <span>"Projects"</span>
                </A>
                <A href="/drive" attr:class="rr-bottom-item">
                    <IconDrive/>
                    <span>"Drive"</span>
                </A>
                <A href="/settings" attr:class="rr-bottom-item">
                    <IconSettings/>
                    <span>"Settings"</span>
                </A>
            </nav>
        </div>
    }
}
