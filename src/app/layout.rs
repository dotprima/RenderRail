use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{
    app::AuthRefresh,
    server_fns::{
        auth::Logout,
        system::{get_system_status, recheck_agy_auth},
    },
};

#[component]
pub fn AppLayout(children: Children) -> impl IntoView {
    let logout_action = ServerAction::<Logout>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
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

    view! {
        <div class="app-shell">
            <header class="topbar">
                <A href="/sessions" attr:class="brand">"RenderRail"</A>
                <nav class="nav-links">
                    <A href="/sessions" attr:class="nav-link">"Sesi"</A>
                    <A href="/queue" attr:class="nav-link">"Antrean"</A>
                    <ActionForm action=logout_action>
                        <button
                            type="submit"
                            class="btn"
                            disabled=move || logout_action.pending().get()
                        >
                            "Keluar"
                        </button>
                    </ActionForm>
                </nav>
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
                                            "Cek Ulang Login agy"
                                        }}
                                    </button>
                                </div>
                            </div>
                        }.into_any()
                    }
                    _ => ().into_any(),
                }}
            </Suspense>

            <main class="main-container">
                {children()}
            </main>
        </div>
    }
}
