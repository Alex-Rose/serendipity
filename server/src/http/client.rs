//! Extracts who sent a request, taking trusted proxies into account.

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, HeaderName, header, request::Parts},
};

use super::App;
use crate::{
    error::Error,
    util::{
        client_address::{TrustProxy, first_value},
        rate_limit::RateLimiter,
    },
};

#[derive(Debug)]
pub struct Client {
    pub ip: IpAddr,
    /// Whether the request came over HTTPS.
    pub secure: bool,
    /// The host name (and port) the browser asked for.
    pub host: String,
}

impl Client {
    fn new(peer: IpAddr, headers: &HeaderMap, trust: &TrustProxy) -> Self {
        let get = |name: HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
        let forwarded = |name| {
            let value = trust.trusts_peer(peer).then(|| get(HeaderName::from_static(name))).flatten();
            value.map(first_value).filter(|value| !value.is_empty())
        };
        // A header sent several times counts as one long list.
        let chain: Vec<_> = headers.get_all("x-forwarded-for").iter().filter_map(|value| value.to_str().ok()).collect();
        Self {
            ip: trust.client_ip(peer, &chain.join(",")),
            secure: forwarded("x-forwarded-proto").is_some_and(|proto| proto.eq_ignore_ascii_case("https")),
            host: forwarded("x-forwarded-host").or_else(|| get(header::HOST)).unwrap_or_default().to_owned(),
        }
    }

    /// Counts this request towards `limiter`.
    pub fn limit(&self, limiter: &RateLimiter) -> Result<(), Error> {
        limiter.hit(self.ip).map_err(|wait| Error::LimitReached {
            message: "Too many attempts. Please wait a bit and try again.".into(),
            retry_after: Some(wait),
        })
    }
}

impl FromRequestParts<Arc<App>> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Self::Rejection> {
        let peer = ConnectInfo::<SocketAddr>::from_request_parts(parts, app).await;
        let ConnectInfo(peer) = peer.expect("served with into_make_service_with_connect_info");
        // HTTP/2 has no Host header: the host is part of the address.
        let mut client = Self::new(peer.ip(), &parts.headers, &app.trust_proxy);
        if client.host.is_empty() {
            client.host = parts.uri.authority().map(ToString::to_string).unwrap_or_default();
        }
        Ok(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn believes_only_trusted_proxies() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "internal:3000".parse().unwrap());
        headers.insert("x-forwarded-for", "1.2.3.4".parse().unwrap());
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        headers.insert("x-forwarded-host", "example.com".parse().unwrap());
        let peer = "127.0.0.1".parse().unwrap();

        let client = Client::new(peer, &headers, &TrustProxy::None);
        assert_eq!((client.ip, client.secure, client.host.as_str()), (peer, false, "internal:3000"));

        let client = Client::new(peer, &headers, &TrustProxy::parse("loopback").unwrap());
        assert_eq!(
            (client.ip.to_string().as_str(), client.secure, client.host.as_str()),
            ("1.2.3.4", true, "example.com")
        );
    }
}
