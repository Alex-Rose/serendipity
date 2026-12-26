//! The only way out for the capture browser.
//!
//! Chromium uses this as its proxy, so every connection a captured page makes
//! goes through here: the page itself, every redirect hop, subresources,
//! popups, WebSockets and service-worker requests. For each one, the proxy
//! resolves the host itself, refuses it if it's private, and connects to the
//! exact address it checked, so a DNS answer that changes between the check
//! and the connection can't get through.
//!
//! It listens on 127.0.0.1 only, on a random port. Pages can't reach it
//! directly: a request to 127.0.0.1 goes through the proxy too, and is refused
//! as private.

use std::{net::SocketAddr, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, combinators::BoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, Uri,
    body::Incoming,
    client::conn::http1 as client,
    header::{self, HeaderName, HeaderValue},
    server::conn::http1 as server,
    service::service_fn,
    upgrade,
};
use hyper_util::rt::TokioIo;
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    time::timeout,
};

use crate::util::address_guard::AddressGuard;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

type Body = BoxBody<Bytes, hyper::Error>;

/// Starts the proxy, which runs for as long as the program does. Returns its address.
pub async fn start(guard: AddressGuard) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => _ = tokio::spawn(serve(stream, guard)),
                Err(error) => {
                    // Usually too many open files: give others time to close.
                    tracing::warn!("Egress proxy: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    });
    Ok(address)
}

async fn serve(stream: TcpStream, guard: AddressGuard) {
    let service = service_fn(move |request| async move {
        let response = match *request.method() {
            Method::CONNECT => tunnel(request, guard).await,
            _ => forward(request, guard).await,
        };
        match response {
            // Chromium would show an error answer as if it were the page.
            // Hanging up tells it that there's no page.
            Err(StatusCode::BAD_GATEWAY) => Err("the site can't be reached"),
            response => Ok(response.unwrap_or_else(refuse)),
        }
    });
    // Errors here are just browsers closing connections.
    _ = server::Builder::new().serve_connection(TokioIo::new(stream), service).with_upgrades().await;
}

fn refuse(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(empty());
    *response.status_mut() = status;
    response
}

fn empty() -> Body {
    Empty::new().map_err(|never| match never {}).boxed()
}

/// Connects to a host if it's allowed.
async fn connect(guard: AddressGuard, uri: &Uri, default_port: Option<u16>) -> Result<TcpStream, StatusCode> {
    let host = uri.host().ok_or(StatusCode::BAD_REQUEST)?;
    let port = uri.port_u16().or(default_port).ok_or(StatusCode::BAD_REQUEST)?;
    let addresses = guard.resolve(host, port).await.ok_or(StatusCode::FORBIDDEN)?;
    match timeout(CONNECT_TIMEOUT, TcpStream::connect(&addresses[..])).await {
        Ok(Ok(stream)) => Ok(stream),
        _ => Err(StatusCode::BAD_GATEWAY),
    }
}

/// https:// and WebSockets: passes bytes back and forth without looking at them.
async fn tunnel(request: Request<Incoming>, guard: AddressGuard) -> Result<Response<Body>, StatusCode> {
    let mut upstream = connect(guard, request.uri(), None).await?;
    tokio::spawn(async move {
        // The connection is ours once the "200 OK" below has been sent.
        if let Ok(browser) = upgrade::on(request).await {
            _ = copy_bidirectional(&mut TokioIo::new(browser), &mut upstream).await;
        }
    });
    Ok(Response::new(empty()))
}

/// Plain http://: the request comes with a full URL, and is passed on.
async fn forward(mut request: Request<Incoming>, guard: AddressGuard) -> Result<Response<Body>, StatusCode> {
    if request.uri().scheme_str() != Some("http") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let upstream = connect(guard, request.uri(), Some(80)).await?;
    let (mut sender, connection) =
        client::handshake(TokioIo::new(upstream)).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    tokio::spawn(connection);

    let host = request.uri().authority().and_then(|host| HeaderValue::from_str(host.as_str()).ok());
    let path = request.uri().path_and_query().map_or("/", |path| path.as_str()).parse();
    *request.uri_mut() = path.map_err(|_| StatusCode::BAD_REQUEST)?;
    remove_hop_by_hop(request.headers_mut());
    request.headers_mut().insert(header::HOST, host.ok_or(StatusCode::BAD_REQUEST)?);

    let mut response = sender.send_request(request).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    remove_hop_by_hop(response.headers_mut());
    Ok(response.map(BodyExt::boxed))
}

/// Removes headers that are about one connection only, not to be passed on.
fn remove_hop_by_hop(headers: &mut HeaderMap) {
    const HOP_BY_HOP: [HeaderName; 9] = [
        header::CONNECTION,
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-connection"),
        header::PROXY_AUTHORIZATION,
        header::PROXY_AUTHENTICATE,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ];
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// A web server that answers one request with "hello", and returns what it got.
    async fn origin() -> (SocketAddr, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let request = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let length = stream.read(&mut request).await.unwrap();
            let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nKeep-Alive: x\r\nX-Kept: 1\r\n\r\nhello";
            stream.write_all(response).await.unwrap();
            String::from_utf8_lossy(&request[..length]).into_owned()
        });
        (address, request)
    }

    /// Sends `request` through a new proxy, returning everything that comes back.
    async fn through_proxy(allow_private: bool, request: String) -> String {
        let proxy = start(AddressGuard::new(allow_private)).await.unwrap();
        let mut stream = TcpStream::connect(proxy).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        _ = timeout(Duration::from_secs(5), stream.read_to_string(&mut response)).await.expect("an answer");
        response
    }

    #[tokio::test]
    async fn refuses_private_addresses() {
        for request in [
            "GET http://127.0.0.1:1/ HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            "GET http://localhost:1/ HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            "CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            "CONNECT [::1]:443 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            "CONNECT 169.254.169.254:80 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        ] {
            let response = through_proxy(false, request.into()).await;
            assert!(response.starts_with("HTTP/1.1 403"), "{request}: {response}");
        }
    }

    #[tokio::test]
    async fn forwards_plain_http() {
        let (address, received) = origin().await;
        let request = format!(
            "GET http://{address}/a?b HTTP/1.1\r\nHost: spoofed\r\nProxy-Connection: x\r\nConnection: close\r\n\r\n"
        );
        let response = through_proxy(true, request).await.to_lowercase();
        assert!(response.starts_with("http/1.1 200") && response.ends_with("hello"), "{response}");
        assert!(response.contains("x-kept") && !response.contains("keep-alive"));
        let received = received.await.unwrap().to_lowercase();
        assert!(received.starts_with("get /a?b http/1.1"), "{received}");
        assert!(received.contains(&format!("host: {address}")));
        assert!(!received.contains("proxy-connection") && !received.contains("spoofed"));
    }

    #[tokio::test]
    async fn tunnels() {
        let (address, received) = origin().await;
        let proxy = start(AddressGuard::new(true)).await.unwrap();
        let mut stream = TcpStream::connect(proxy).await.unwrap();
        stream.write_all(format!("CONNECT {address} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
        let mut answer = [0; 1024];
        let length = stream.read(&mut answer).await.unwrap();
        assert!(answer[..length].starts_with(b"HTTP/1.1 200"));

        stream.write_all(b"anything at all").await.unwrap();
        let length = stream.read(&mut answer).await.unwrap();
        assert!(answer[..length].ends_with(b"hello"));
        assert_eq!(received.await.unwrap(), "anything at all");
    }

    #[tokio::test]
    async fn hangs_up_when_a_site_is_down() {
        // Port 9 is hardly ever in use.
        for request in ["GET http://127.0.0.1:9/ HTTP/1.1", "CONNECT 127.0.0.1:9 HTTP/1.1"] {
            assert_eq!(through_proxy(true, format!("{request}\r\nHost: x\r\n\r\n")).await, "");
        }
    }

    #[tokio::test]
    async fn refuses_other_requests() {
        let response = through_proxy(true, "GET /direct HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".into()).await;
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    }
}
