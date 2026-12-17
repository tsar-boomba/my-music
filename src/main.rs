use std::{io::IsTerminal, net::SocketAddr, sync::Arc, time::Duration};

use api::api_router;
use axum::{Router, extract};
use color_eyre::eyre::{Context, eyre};
use config::Config;
use db::{StorageBackend, User};
pub use error::ApiError;
use http::{HeaderValue, Method, header::SET_COOKIE};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use static_files::handle_static;
use tokio::{net::TcpListener, signal};
use tower_http::{
    CompressionLevel,
    compression::{
        CompressionLayer, Predicate,
        predicate::{NotForContentType, SizeAbove},
    },
    cors::{AllowHeaders, AllowOrigin, CorsLayer},
    normalize_path::NormalizePathLayer,
    trace::TraceLayer,
};

mod api;
mod config;
mod db;
mod error;
mod jobs;
mod radio;
mod settings;
mod static_files;
mod yt_dlp;

#[global_allocator]
static GLOCAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> color_eyre::Result<()> {
    let config = Config::from_json(&std::fs::read_to_string("./my-music-config.json")?)?;

    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(&config.tracing_filter)
        .init();

    let mut rt_builder = if config.multi_thread_runtime {
        tokio::runtime::Builder::new_multi_thread()
    } else {
        tokio::runtime::Builder::new_current_thread()
    };

    if let Some(num_workers) = config.runtime_workers {
        rt_builder.worker_threads(num_workers);
    }

    rt_builder.enable_all().build()?.block_on(server(config))
}

async fn server(config: Config) -> color_eyre::Result<()> {
    tracing::debug!("{config:#?}");
    let config = Arc::new(config);
    let cors_layer = if cfg!(debug_assertions) {
        CorsLayer::very_permissive().expose_headers([SET_COOKIE])
    } else {
        let own = HeaderValue::try_from(
            config
                .domain
                .host()
                .ok_or(eyre!("config.domain must have a host"))?,
        )?;
        // What users share is for any site, like a portfolio's now playing
        let public = format!("{}/api/public/", config.domain.path().trim_end_matches('/'));
        CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(move |origin, request| {
                *origin == own || request.uri.path().starts_with(&public)
            }))
            .expose_headers([SET_COOKIE])
            .allow_headers(AllowHeaders::mirror_request())
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
    };

    let sqlite_options = SqliteConnectOptions::new()
        .filename(config.data_dir.join("db"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal) // readers don't block the writer
        .synchronous(SqliteSynchronous::Normal) // safe with WAL, far fewer fsyncs
        .busy_timeout(Duration::from_secs(5)) // wait instead of failing with SQLITE_BUSY
        .foreign_keys(true)
        .statement_cache_capacity(512)
        .pragma("cache_size", "-64000") // ~64 MB page cache
        .pragma("temp_store", "memory")
        .pragma("mmap_size", "268435456") // 256 MB memory-mapped I/O
        .optimize_on_close(true, None); // runs PRAGMA optimize
    let sqlite = sqlx::SqlitePool::connect_with(sqlite_options).await?;
    sqlx::migrate!().run(&sqlite).await?;
    StorageBackend::try_insert_new("init", &config.init_storage_backend, &sqlite).await?;
    StorageBackend::update_config("init", &config.init_storage_backend, &sqlite).await?;
    User::try_insert_new(&config.init_username, &config.init_password, true, &sqlite).await?;

    let base_path = config.domain.path().trim_end_matches("/");

    settings::init(&sqlite, &config).await?;
    jobs::start(sqlite.clone(), config.clone()).await?;
    api::spawn_upload_cleanup(config.clone(), sqlite.clone());
    radio::spawn(sqlite.clone());
    db::storage_reads::spawn_flush(sqlite.clone());

    let api_router = api_router(config.clone(), sqlite)?;

    let base_router = Router::<Arc<Config>>::new()
        .fallback({
            let base_path = Arc::<str>::from(base_path);
            async move |extract::State(config): extract::State<Arc<Config>>,
                        req: extract::Request| {
                let path = req.uri().path().trim_start_matches(&*base_path.clone());
                handle_static(&config, path).await
            }
        })
        .with_state(config.clone())
        .nest(&format!("{base_path}/api"), api_router)
        .layer(
            CompressionLayer::new()
                .quality(CompressionLevel::Fastest)
                .compress_when(
                    SizeAbove::new(4 * 1024)
                        .and(NotForContentType::GRPC)
                        .and(NotForContentType::IMAGES)
                        .and(NotForContentType::SSE)
                        .and(NotForContentType::const_new("audio/"))
                        .and(NotForContentType::const_new("video/")),
                ),
        )
        .layer(cors_layer)
        .layer(TraceLayer::new_for_http())
        .layer(NormalizePathLayer::trim_trailing_slash());

    let listener = TcpListener::bind(config.listen_addr)
        .await
        .context("failed to bind to tcp socket")?;
    tracing::info!("Started my-music on http://{}", config.listen_addr);
    Ok(axum::serve(
        listener,
        base_router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => println!(),
        _ = terminate => println!(),
    }
}
