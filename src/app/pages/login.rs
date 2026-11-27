use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use crate::{
    app::{
        components::{icons::IconBrandMark, shell::ThemeToggleButton, states::AlertBanner},
        AuthRefresh,
    },
    server_fns::auth::Login,
};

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
        <div class="auth-page">
            <div class="auth-theme-corner">
                <ThemeToggleButton compact=true/>
            </div>

            <main class="auth-card">
                <div class="auth-brand-row">
                    <IconBrandMark/>
                    <h1 class="auth-title">"RenderRail"</h1>
                </div>
                <p class="auth-desc">
                    "Masuk dengan password server untuk mengakses sesi terminal, antrean video, dan workspace project."
                </p>

                {move || error_message().map(|msg| view! {
                    <AlertBanner message=msg variant="error"/>
                })}

                <ActionForm action=login_action>
                    <div class="form-group">
                        <label class="form-label" for="password">"Password Server"</label>
                        <input
                            id="password"
                            name="password"
                            type="password"
                            class="input"
                            placeholder="Masukkan password..."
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
            </main>
        </div>
    }
}
