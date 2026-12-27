//! Protects the API from requests made by other sites.
//!
//! The session cookie is `SameSite=Lax`; on top of that, changes must be JSON
//! (which a cross-site form can't send) from this site's own origin.

use axum::{
    body::HttpBody,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::Response,
};
use url::Url;

use super::{client::Client, error::json_error};

pub async fn same_origin_json(client: Client, request: Request, next: Next) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        if !same_origin(request.headers(), &client) {
            return json_error(StatusCode::FORBIDDEN, "Cross-site request refused.");
        }
        // Requests without a body (DELETE, logout) have nothing to check.
        if !request.body().is_end_stream() && !is_json(request.headers()) {
            return json_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Expected JSON.");
        }
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

/// Requests that aren't from a browser have no `Origin`, which is fine: they
/// don't have someone else's cookies either.
fn same_origin(headers: &HeaderMap, client: &Client) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else { return true };
    let host = origin.to_str().ok().and_then(|origin| Url::parse(origin).ok()).and_then(|origin| {
        let host = origin.host_str()?;
        Some(origin.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
    });
    host.is_some_and(|host| host.eq_ignore_ascii_case(&client.host))
}

fn is_json(headers: &HeaderMap) -> bool {
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let essence = content_type.split(';').next().unwrap_or_default();
    essence.trim().eq_ignore_ascii_case("application/json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(origin: &str, host: &str) -> bool {
        let headers = HeaderMap::from_iter([(header::ORIGIN, origin.parse().unwrap())]);
        same_origin(&headers, &Client { ip: [127, 0, 0, 1].into(), secure: false, host: host.into() })
    }

    #[test]
    fn origins() {
        assert!(allowed("https://example.com", "example.com"));
        assert!(allowed("http://localhost:3000", "localhost:3000"));
        for other in ["https://evil.example", "http://example.com:8080", "null", "https://example.com.evil.example"] {
            assert!(!allowed(other, "example.com"), "{other}");
        }
    }

    #[test]
    fn json_only() {
        let with = |value: &str| is_json(&HeaderMap::from_iter([(header::CONTENT_TYPE, value.parse().unwrap())]));
        assert!(with("application/json; charset=utf-8"));
        assert!(!with("text/plain"));
        assert!(!with("application/x-www-form-urlencoded"));
        assert!(!is_json(&HeaderMap::new()));
    }
}
