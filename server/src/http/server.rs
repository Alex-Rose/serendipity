//! Accepts connections and serves them.
//!
//! `axum::serve` does this in one line, but puts no limit on how long a client
//! may take to send its request. Anyone could then use up all connections by
//! opening many and leaving them unfinished.
//!
//! It speaks HTTP/1.1 only, as reverse proxies do with the servers behind them.

use std::{net::SocketAddr, time::Duration};

use axum::{Router, extract::ConnectInfo, extract::Request};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// How long a request's headers may take, and how long a connection may stay
/// open without a new request. Longer than reverse proxies keep theirs.
const HEADER_TIMEOUT: Duration = Duration::from_secs(75);

/// How long requests get to finish when the server stops.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

/// Serves `router` until `stopping` is cancelled.
pub async fn serve(listener: TcpListener, router: Router, stopping: CancellationToken) {
    serve_with(listener, router, stopping, HEADER_TIMEOUT).await;
}

async fn serve_with(listener: TcpListener, router: Router, stopping: CancellationToken, header_timeout: Duration) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(header_timeout);
    let connections = GracefulShutdown::new();

    while let Some(accepted) = stopping.run_until_cancelled(listener.accept()).await {
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                // Usually too many open files: give others time to close.
                tracing::warn!("Accepting a connection: {error}");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let service = with_peer(router.clone(), peer);
        let connection = connections.watch(http.serve_connection(TokioIo::new(stream), service_fn(service)));
        // Errors here are just browsers closing connections.
        tokio::spawn(async move { _ = connection.await });
    }

    drop(listener);
    if timeout(SHUTDOWN_GRACE, connections.shutdown()).await.is_err() {
        tracing::warn!("Some requests didn't finish in time");
    }
}

/// Tells the router's handlers who's connected.
fn with_peer(
    router: Router,
    peer: SocketAddr,
) -> impl Fn(hyper::Request<Incoming>) -> tower::util::Oneshot<Router, Request> {
    move |request| {
        let mut request = request.map(axum::body::Body::new);
        request.extensions_mut().insert(ConnectInfo(peer));
        router.clone().oneshot(request)
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    use super::*;

    async fn start(stopping: CancellationToken) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let router = Router::new()
            .route("/", get(async |ConnectInfo(peer): ConnectInfo<SocketAddr>| peer.ip().to_string()))
            .route("/slow", get(async || sleep(Duration::from_millis(300)).await));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        (address, tokio::spawn(serve_with(listener, router, stopping, Duration::from_millis(200))))
    }

    /// Sends `request`, and returns what came back once the server hangs up.
    async fn exchange(address: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut response)).await.expect("the server hangs up");
        String::from_utf8(response).unwrap()
    }

    #[tokio::test]
    async fn hangs_up_on_clients_that_dont_finish() {
        let (address, _) = start(CancellationToken::new()).await;
        exchange(address, "").await;
        exchange(address, "GET / HT").await;
        // One request, and then nothing.
        let response = exchange(address, "GET / HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(response.starts_with("HTTP/1.1 200") && response.ends_with("127.0.0.1"), "{response}");
    }

    #[tokio::test]
    async fn finishes_requests_before_stopping() {
        let stopping = CancellationToken::new();
        let (address, server) = start(stopping.clone()).await;
        let request = tokio::spawn(async move { exchange(address, "GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").await });
        sleep(Duration::from_millis(100)).await;
        stopping.cancel();
        assert!(request.await.unwrap().starts_with("HTTP/1.1 200"));
        timeout(Duration::from_secs(5), server).await.expect("stops").unwrap();
        assert!(TcpStream::connect(address).await.is_err());
    }
}
