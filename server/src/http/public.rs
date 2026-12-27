//! A page's public data, in the same layout as a static dashboard:
//! `/<slug>/links.json` and `/<slug>/screenshots/<name>`.

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use tokio_util::{compat::FuturesAsyncReadCompatExt, io::ReaderStream};

use super::{App, AppState, NOINDEX, error::Result, json, not_found};
use crate::{
    error::Error,
    store::{Link, User},
};

async fn owner(app: &App, slug: &str) -> Result<User, Error> {
    app.accounts.by_slug(slug).await?.ok_or(Error::NotFound("There's nothing at this address.".into()))
}

pub async fn links(State(app): AppState, Path(slug): Path<String>, headers: HeaderMap) -> Result<Response> {
    let owner = owner(&app, &slug).await?;
    // Browsers ask again on every visit ("no-cache"). If nothing changed, a
    // short "not modified" saves sending, and even loading, all thumbnails.
    // The tag is computed first: if a link changes in between, the tag is the
    // old one, and the next visit simply loads everything again.
    let fingerprint = app.store.links_fingerprint(owner.id).await?;
    let etag = format!("\"{}\"", BASE64_URL_SAFE_NO_PAD.encode(fingerprint));
    let caching = [
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        (header::ETAG, HeaderValue::from_str(&etag).expect("base64 is a valid header")),
        NOINDEX,
    ];
    if has_current_version(&headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, caching).into_response());
    }
    let links = app.store.links_of(owner.id).await?;
    let record = |link: &Link| serde_json::to_vec(&json::LinkRecord::from(link));
    Ok((caching, json::stream_array("{\"version\":1,\"links\":", links, record, "}")).into_response())
}

fn has_current_version(headers: &HeaderMap, etag: &str) -> bool {
    let sent = headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|value| value.to_str().ok());
    // Reverse proxies that compress mark the tag as weak: W/"...".
    sent.flat_map(|value| value.split(',')).any(|tag| tag.trim().trim_start_matches("W/") == etag)
}

pub async fn screenshot(State(app): AppState, Path((slug, name)): Path<(String, String)>) -> Result<Response> {
    let owner = owner(&app, &slug).await?;
    let Some(screenshot) = app.store.screenshot(owner.id, &name).await? else {
        return Ok(not_found().into_response());
    };
    let headers = [
        (header::CONTENT_TYPE, screenshot.content_type),
        (header::CONTENT_LENGTH, screenshot.length.to_string()),
        // Names include a timestamp, so a file never changes.
        (header::CACHE_CONTROL, "private, max-age=31536000, immutable".to_owned()),
    ];
    // The database driver and axum use different "async reader" traits;
    // `compat` adapts one to the other.
    let content = ReaderStream::with_capacity(screenshot.content.compat(), 64 * 1024);
    Ok((headers, Body::from_stream(content)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_etags() {
        let sent = |value: &str| {
            has_current_version(&HeaderMap::from_iter([(header::IF_NONE_MATCH, value.parse().unwrap())]), "\"a\"")
        };
        assert!(sent("\"a\""));
        assert!(sent("W/\"a\""));
        assert!(sent("\"b\", \"a\""));
        assert!(!sent("\"b\""));
        assert!(!has_current_version(&HeaderMap::new(), "\"a\""));
    }
}
