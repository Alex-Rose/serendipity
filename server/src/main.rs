use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use serendipity_server::{
    config::Config,
    http::{self, App, Site},
    links::LinkService,
    preview,
    store::Store,
    util::address_guard::AddressGuard,
};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

/// How long requests get to finish when the server stops.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,chromiumoxide=off"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    // Put the parts together. Each only gets what it needs.
    let config = Config::from_env()?;
    let site = Site::load(&config.site_dir)?;
    let store = Store::connect(&config.mongodb_uri).await.context("connecting to MongoDB")?;
    let guard = AddressGuard::new(config.allow_private_urls);
    let previewer = preview::from_config(config.preview.as_ref(), guard).await?;
    let links = Arc::new(LinkService::new(store.clone(), guard, previewer.clone()));
    let app = App::new(&config, store, links.clone(), site);

    let listener = listen(config.port).await.with_context(|| format!("listening on port {}", config.port))?;
    tracing::info!("serendipity server on http://localhost:{}", config.port);

    let stopping = stop_signal()?;
    let queue = tokio::spawn({
        let stopping = stopping.clone();
        async move { stopping.run_until_cancelled(links.run_queue()).await }
    });
    let service = http::router(app).into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, service).with_graceful_shutdown(stopping.clone().cancelled_owned());
    let deadline = async {
        stopping.cancelled().await;
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };
    tokio::select! {
        result = async { server.await } => result?,
        () = deadline => tracing::warn!("Some requests didn't finish in time"),
    }

    _ = queue.await;
    if let Some(previewer) = previewer {
        previewer.shutdown().await;
    }
    Ok(())
}

/// Listens on IPv6 and IPv4, or on IPv4 only where there's no IPv6.
async fn listen(port: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).await {
        Err(error) if error.kind() != std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
        }
        result => result,
    }
}

/// Cancelled when the server is asked to stop (Ctrl+C, or `docker stop`).
fn stop_signal() -> std::io::Result<CancellationToken> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let stopping = CancellationToken::new();
    let token = stopping.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!("Stopping");
        token.cancel();
    });
    Ok(stopping)
}
