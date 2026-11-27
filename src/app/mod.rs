pub mod layout;
pub mod pages;

use leptos::prelude::*;
use leptos_meta::{provide_meta_context, MetaTags, Stylesheet, Title};
use leptos_router::{
    components::{Redirect, Route, Router, Routes},
    path,
};

use crate::server_fns::auth::check_auth;

use self::pages::{
    login::LoginPage, queue::QueuePage, session_detail::SessionDetailPage, sessions::SessionsPage,
};

#[derive(Clone, Copy)]
pub struct AuthRefresh(pub RwSignal<u64>);

pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="id">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1, interactive-widget=resizes-content"/>
                <link rel="stylesheet" href="/vendor/xterm/xterm.css"/>
                <script src="/vendor/xterm/xterm.js"></script>
                <script src="/vendor/xterm/addon-fit.js"></script>
                <script src="/js/xterm_bridge.js"></script>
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

    let auth_resource = Resource::new(move || auth_version.get(), |_| check_auth());

    view! {
        <Title text="RenderRail"/>
        <Stylesheet id="leptos" href="/pkg/renderrail.css"/>
        <Router>
            <Routes fallback=|| view! {
                <main class="main-container">
                    <div class="card">
                        <h1 class="page-title">"404 - Halaman tidak ditemukan"</h1>
                        <p class="muted">"Periksa kembali alamat yang diakses."</p>
                    </div>
                </main>
            }>
                <Route path=path!("/") view=move || view! { <Redirect path="/sessions"/> }/>
                <Route
                    path=path!("/login")
                    view=move || view! {
                        <Suspense fallback=|| view! { <div class="main-container muted">"Memuat..."</div> }>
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
        <Suspense fallback=|| view! { <div class="main-container muted">"Memeriksa sesi..."</div> }>
            {move || match auth_resource.get() {
                Some(Ok(true)) => children().into_any(),
                Some(Ok(false)) | Some(Err(_)) => view! { <Redirect path="/login"/> }.into_any(),
                None => view! { <div class="main-container muted">"Memuat..."</div> }.into_any(),
            }}
        </Suspense>
    }
}
