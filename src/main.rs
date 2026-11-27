#[cfg(feature = "ssr")]
mod server {
    use std::{
        io::{self, BufRead},
        net::SocketAddr,
        sync::Arc,
    };

    use axum::{
        body::Body,
        extract::{ConnectInfo, State},
        http::Request,
        response::{IntoResponse, Response},
        routing::get,
        Router,
    };
    use leptos::prelude::*;
    use leptos_axum::{generate_route_list, handle_server_fns_with_context, LeptosRoutes};
    use tower_http::{limit::RequestBodyLimitLayer, trace::TraceLayer};
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

    use renderrail::{
        agy_check::AgyHealthMonitor,
        app::{shell, App},
        auth::{extract_client_ip, password, AuthService, ClientIp},
        config::AppConfig,
        db,
        installer::AgyInstaller,
        pty::SessionManager,
        routes,
        state::AppState,
        worker::{cleanup, JobWorker},
        workspace::{ProjectWatcherHub, ProjectWorkspace},
    };

    pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
        dotenvy::dotenv().ok();

        let args: Vec<String> = std::env::args().collect();
        if let Some(cmd) = args.get(1).map(String::as_str) {
            match cmd {
                "hash-password" => {
                    let from_stdin = args.iter().any(|a| a == "--stdin");
                    run_hash_password(from_stdin)?;
                    return Ok(());
                }
                "-h" | "--help" => {
                    println!(
                        "Penggunaan:\n  renderrail                     Jalankan web server\n  renderrail hash-password       Buat hash Argon2 secara interaktif\n  renderrail hash-password --stdin  Baca password dari stdin"
                    );
                    return Ok(());
                }
                other => {
                    eprintln!("Subcommand tidak dikenal: {other}");
                    std::process::exit(2);
                }
            }
        }

        init_tracing();

        let config = Arc::new(AppConfig::load()?);
        let addr = config.socket_addr()?;

        let pool = db::connect_and_migrate(&config.database).await?;
        let auth = Arc::new(AuthService::from_config(&config)?);
        let agy_health = Arc::new(AgyHealthMonitor::new(pool.clone(), config.clone()));
        let _ = agy_health.check_now().await;

        let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &config.workspace.root)?);
        let _ = workspace.reconcile_on_startup().await?;
        let watchers = Arc::new(
            ProjectWatcherHub::new(config.workspace.clone()).with_rename_hook(
                db::drive::build_watcher_rename_hook(
                    pool.clone(),
                    tokio::runtime::Handle::current(),
                ),
            ),
        );

        let sessions = Arc::new(SessionManager::new(
            pool.clone(),
            config.clone(),
            workspace.clone(),
        ));
        sessions.recover_on_startup().await?;

        let worker = Arc::new(JobWorker::new(
            pool.clone(),
            config.clone(),
            workspace.clone(),
            sessions.clone(),
            agy_health.clone(),
        ));
        worker.recover_on_startup().await?;
        worker.start();

        let installer = Arc::new(AgyInstaller::new(
            pool.clone(),
            config.clone(),
            sessions.clone(),
            agy_health.clone(),
            worker.clone(),
        ));

        let (cleanup_shutdown_tx, cleanup_shutdown_rx) = tokio::sync::watch::channel(false);
        cleanup::spawn_cleanup_task(pool.clone(), config.cleanup.clone(), cleanup_shutdown_rx);

        let mut conf = get_configuration(None)?;
        conf.leptos_options.site_addr = addr;
        let leptos_options = conf.leptos_options;

        let app_state = AppState {
            leptos_options: leptos_options.clone(),
            config: config.clone(),
            db: pool,
            auth,
            agy_health,
            workspace,
            watchers,
            sessions: sessions.clone(),
            worker: worker.clone(),
            installer,
        };

        let leptos_routes = generate_route_list(App);

        let app = Router::new()
            .route("/healthz", get(routes::health::healthz))
            .route("/ws/sessions/{id}", get(routes::ws::session_ws))
            .route("/ws/projects/{id}/files", get(routes::ws_files::project_files_ws))
            .route(
                "/api/projects/{id}/files/{*path}",
                get(routes::files::serve_project_file),
            )
            .route(
                "/api/jobs/{id}/download",
                get(routes::download::download_job_output),
            )
            .route(
                "/api/{*fn_name}",
                get(server_fn_handler).post(server_fn_handler),
            )
            .leptos_routes_with_handler(leptos_routes, get(leptos_routes_handler))
            .fallback(leptos_axum::file_and_error_handler::<AppState, _>(shell))
            .layer(RequestBodyLimitLayer::new(1024 * 1024))
            .layer(TraceLayer::new_for_http())
            .with_state(app_state);

        tracing::info!(%addr, "RenderRail mendengarkan koneksi");
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown_signal())
        .await?;

        tracing::info!("Shutdown diterima, menghentikan worker dan flush sesi aktif...");
        let _ = cleanup_shutdown_tx.send(true);
        worker.shutdown_and_wait().await;
        sessions.shutdown_graceful().await;
        tracing::info!("RenderRail berhenti dengan bersih");

        Ok(())
    }

    async fn shutdown_signal() {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };

        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut sigterm) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                sigterm.recv().await;
            }
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    }

    async fn server_fn_handler(
        State(state): State<AppState>,
        request: Request<Body>,
    ) -> impl IntoResponse {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        let client_ip = ClientIp(extract_client_ip(
            request.headers(),
            peer,
            state.auth.trusted_proxies(),
        ));
        handle_server_fns_with_context(
            move || {
                provide_context(state.clone());
                provide_context(client_ip);
            },
            request,
        )
        .await
    }

    async fn leptos_routes_handler(
        State(state): State<AppState>,
        request: Request<Body>,
    ) -> Response {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        let client_ip = ClientIp(extract_client_ip(
            request.headers(),
            peer,
            state.auth.trusted_proxies(),
        ));
        let leptos_options = state.leptos_options.clone();
        let handler = leptos_axum::render_app_to_stream_with_context(
            move || {
                provide_context(state.clone());
                provide_context(client_ip);
            },
            move || shell(leptos_options.clone()),
        );
        handler(request).await.into_response()
    }

    fn run_hash_password(from_stdin: bool) -> Result<(), Box<dyn std::error::Error>> {
        let plain = if from_stdin {
            let mut buf = String::new();
            io::stdin().lock().read_line(&mut buf)?;
            buf.trim_end_matches(&['\r', '\n'][..]).to_string()
        } else {
            let first = rpassword::prompt_password("Password baru: ")?;
            let second = rpassword::prompt_password("Ulangi password: ")?;
            if first != second {
                return Err("Password tidak cocok".into());
            }
            first
        };

        let hash = password::hash_password(&plain)?;
        println!("{hash}");
        Ok(())
    }

    fn init_tracing() {
        let env_filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("renderrail=info,tower_http=info"));
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer())
            .init();
    }
}

#[cfg(feature = "ssr")]
#[tokio::main]
async fn main() {
    if let Err(err) = server::run().await {
        eprintln!("Gagal menjalankan renderrail: {err}");
        std::process::exit(1);
    }
}

#[cfg(not(feature = "ssr"))]
fn main() {}
