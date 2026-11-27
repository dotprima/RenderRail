pub mod components;
pub mod layout;
pub mod pages;

use leptos::prelude::*;
use leptos_meta::{provide_meta_context, MetaTags, Stylesheet, Title};
use leptos_router::{
    components::{A, Redirect, Route, Router, Routes},
    path,
};

use crate::server_fns::auth::check_auth;

use self::{
    components::{
        shell::{HeaderConnBadge, ShellConnectionContext},
        states::ListSkeleton,
    },
    pages::{
        drive::DrivePage, login::LoginPage, projects::ProjectsPage, queue::QueuePage,
        session_detail::SessionDetailPage, sessions::SessionsPage, settings::SettingsPage,
    },
};

#[derive(Clone, Copy)]
pub struct AuthRefresh(pub RwSignal<u64>);

pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="id" data-theme="dark">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1, interactive-widget=resizes-content"/>
                <meta name="theme-color" content="#0b0d10"/>
                <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>
                <script src="/js/theme.js"></script>
                <link rel="stylesheet" href="/vendor/xterm/xterm.css"/>
                <script src="/vendor/xterm/xterm.js"></script>
                <script src="/vendor/xterm/addon-fit.js"></script>
                <script src="/js/xterm_bridge.js"></script>
                <script defer src="/vendor/codemirror/cm6-bundle.js"></script>
                <script defer src="/vendor/marked/markdown-bundle.js"></script>
                <script defer src="/vendor/mammoth/mammoth.browser.min.js"></script>
                <script defer src="/js/viewer_bridge.js"></script>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();

    let auth_version = RwSignal::new(0u64);
    provide_context(AuthRefresh(auth_version));

    let conn_badge = RwSignal::new(Option::<HeaderConnBadge>::None);
    provide_context(ShellConnectionContext(conn_badge));

    let auth_resource = Resource::new(move || auth_version.get(), |_| check_auth());

    view! {
        <Title text="RenderRail"/>
        <Stylesheet id="leptos" href="/pkg/renderrail.css"/>
        <Router>
            <Routes fallback=|| view! {
                <div class="auth-page">
                    <div class="auth-card">
                        <h1 class="auth-title">"404 — Halaman tidak ditemukan"</h1>
                        <p class="auth-desc">"Alamat yang diakses tidak tersedia di RenderRail."</p>
                        <A href="/sessions" attr:class="btn btn-primary btn-block">"Kembali ke Sesi"</A>
                    </div>
                </div>
            }>
                <Route path=path!("/") view=move || view! { <Redirect path="/sessions"/> }/>
                <Route
                    path=path!("/login")
                    view=move || view! {
                        <Suspense fallback=|| view! {
                            <div class="auth-page"><div class="auth-card"><ListSkeleton rows=2/></div></div>
                        }>
                            {move || match auth_resource.get() {
                                Some(Ok(true)) => view! { <Redirect path="/sessions"/> }.into_any(),
                                _ => view! { <LoginPage/> }.into_any(),
                            }}
                        </Suspense>
                    }
                />
                <Route
                    path=path!("/sessions")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <SessionsPage/>
                        </RequireAuth>
                    }
                />
                <Route
                    path=path!("/sessions/:id")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <SessionDetailPage/>
                        </RequireAuth>
                    }
                />
                <Route
                    path=path!("/queue")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <QueuePage/>
                        </RequireAuth>
                    }
                />
                <Route
                    path=path!("/projects")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <ProjectsPage/>
                        </RequireAuth>
                    }
                />
                <Route
                    path=path!("/drive")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <DrivePage/>
                        </RequireAuth>
                    }
                />
                <Route
                    path=path!("/settings")
                    view=move || view! {
                        <RequireAuth auth_resource>
                            <SettingsPage/>
                        </RequireAuth>
                    }
                />
            </Routes>
        </Router>
    }
}

#[component]
fn RequireAuth(
    auth_resource: Resource<Result<bool, ServerFnError>>,
    children: ChildrenFn,
) -> impl IntoView {
    view! {
        <Suspense fallback=|| view! {
            <div class="rr-main"><ListSkeleton rows=3/></div>
        }>
            {move || match auth_resource.get() {
                Some(Ok(true)) => children().into_any(),
                Some(Ok(false)) | Some(Err(_)) => view! { <Redirect path="/login"/> }.into_any(),
                None => view! { <div class="rr-main"><ListSkeleton rows=3/></div> }.into_any(),
            }}
        </Suspense>
    }
}
