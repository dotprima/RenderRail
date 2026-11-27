use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use crate::{app::AuthRefresh, server_fns::auth::Login};

#[component]
pub fn LoginPage() -> impl IntoView {
    let login_action = ServerAction::<Login>::new();
    let auth_refresh = expect_context::<AuthRefresh>();
    let navigate = use_navigate();

    Effect::new(move |_| {
        if let Some(Ok(())) = login_action.value().get() {
            auth_refresh.0.update(|v| *v += 1);
            navigate("/sessions", Default::default());
        }
    });

    let error_message = move || match login_action.value().get() {
        Some(Err(err)) => {
            let msg = err.to_string();
            Some(
                msg.strip_prefix("error running server function: ")
                    .unwrap_or(&msg)
                    .to_string(),
            )
        }
        _ => None,
    };

    view! {
        <div class="auth-wrap">
            <div class="card">
                <div class="page-header">
                    <h1 class="page-title">"RenderRail"</h1>
                </div>
                <p class="muted">"Masuk dengan password server untuk mengakses kontrol sesi dan antrean."</p>

                {move || error_message().map(|msg| view! {
                    <div class="alert alert-error" role="alert">{msg}</div>
                })}

                <ActionForm action=login_action>
                    <div class="form-group">
                        <label class="form-label" for="password">"Password"</label>
                        <input
                            id="password"
                            name="password"
                            type="password"
                            class="input"
                            autocomplete="current-password"
                            required
                        />
                    </div>
                    <button
                        type="submit"
                        class="btn btn-primary btn-block"
                        disabled=move || login_action.pending().get()
                    >
                        {move || if login_action.pending().get() { "Memverifikasi..." } else { "Masuk" }}
                    </button>
                </ActionForm>
            </div>
        </div>
    }
}
