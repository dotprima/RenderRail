use leptos::prelude::*;
use leptos_router::{components::A, hooks::use_navigate};

use crate::{app::AuthRefresh, server_fns::auth::Logout};

#[component]
pub fn AppLayout(children: Children) -> impl IntoView {
    let logout_action = ServerAction::<Logout>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
    let navigate = use_navigate();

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
            <main class="main-container">
                {children()}
            </main>
        </div>
    }
}
