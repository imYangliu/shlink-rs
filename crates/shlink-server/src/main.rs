mod geolite;

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use shlink_cli::{Cli, execute_non_serve, exit_code_for_error};
use shlink_core::AppConfig;
use shlink_core::config::LogsFormat;
use shlink_db::DatabasePool;
use shlink_rest::{AppState, build_router};
use tokio::net::TcpListener;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();

    let cli = match Cli::try_parse_compatible(std::env::args_os()) {
        Ok(cli) => cli,
        Err(err) => {
            let code = err.exit_code();
            let _ = err.print();
            return ExitCode::from(u8::try_from(code).unwrap_or(2));
        }
    };

    let config = match AppConfig::from_env() {
        Ok(cfg) => Arc::new(cfg),
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return ExitCode::from(2);
        }
    };

    init_tracing(config.server.logs_format, cli.is_serve());

    if !cli.is_serve() {
        return match execute_non_serve(cli.into_command(), &config).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let code = exit_code_for_error(&err);
                eprintln!("Error: {err}");
                ExitCode::from(u8::try_from(code).unwrap_or(1))
            }
        };
    }

    if let Err(err) = run_server(config).await {
        error!("Server error: {err}");
        return ExitCode::from(1);
    }

    ExitCode::SUCCESS
}

fn init_tracing(format: LogsFormat, is_serve: bool) {
    let default_filter = if is_serve { "info,shlink_rs=debug,shlink_rest=debug" } else { "warn" };
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));

    match (format, is_serve) {
        (LogsFormat::Json, true) => {
            let _ = tracing_subscriber::fmt().json().with_env_filter(env_filter).try_init();
        }
        (LogsFormat::Json, false) => {
            let _ = tracing_subscriber::fmt()
                .json()
                .with_writer(std::io::stderr)
                .with_env_filter(env_filter)
                .try_init();
        }
        (LogsFormat::Console, true) => {
            let _ = tracing_subscriber::fmt().with_env_filter(env_filter).try_init();
        }
        (LogsFormat::Console, false) => {
            let _ = tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(env_filter)
                .try_init();
        }
    }
}

async fn run_server(config: Arc<AppConfig>) -> anyhow::Result<()> {
    anyhow::ensure!(config.redis.sentinel_service.is_none(), "Redis Sentinel is unsupported");
    let db = DatabasePool::connect(&config.db).await?;
    db.ping().await?;
    db.migrate(config.initial_api_key.as_deref()).await?;

    if config.url_shortener.mode == shlink_core::ShortUrlMode::Loose {
        db.short_urls().check_loose_codes().await?;
    }
    let state = AppState::new(Arc::clone(&config), db);
    let shutdown_db = state.db.clone();
    geolite::spawn_geolite_updates(state.clone());

    let app = build_router(state);
    let bind_target = format!("{}:{}", config.server.host, config.server.port);
    let listener = TcpListener::bind(&bind_target).await?;
    let local_addr = listener.local_addr()?;

    info!(
        driver = %config.db.driver,
        base_path = %config.server.base_path,
        web_ui = config.server.embedded_web_ui_enabled,
        web_ui_dir = ?config.server.web_ui_dir,
        "starting shlink-rs server on http://{local_addr}"
    );

    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    shlink_rest::db_exec::drain().await;
    shutdown_db.close().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            error!("Failed to install Ctrl+C signal handler: {err}");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                error!("Failed to install SIGTERM signal handler: {err}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }

    info!("Shutdown signal received, draining HTTP connections");
}
