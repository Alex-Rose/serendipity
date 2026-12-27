//! JSON bodies, in and out.

use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    body::Body,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bson::DateTime;
use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use mongodb::bson;
use serde::{Serialize, de::DeserializeOwned};
use time::{OffsetDateTime, format_description::BorrowedFormatItem, macros::format_description};

use tokio::time::timeout;

use super::{App, error::json_error};
use crate::store::Link;

/// How long a body may take to arrive. They're all tiny.
const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// Like [`axum::Json`], but refuses bad input in the API's error format.
pub struct JsonBody<T>(pub T);

impl<T: DeserializeOwned> FromRequest<Arc<App>> for JsonBody<T> {
    type Rejection = Response;

    async fn from_request(request: Request, app: &Arc<App>) -> Result<Self, Response> {
        let Ok(body) = timeout(BODY_TIMEOUT, Json::from_request(request, app)).await else {
            return Err(json_error(StatusCode::REQUEST_TIMEOUT, "That took too long to arrive. Please try again."));
        };
        match body {
            Ok(Json(body)) => Ok(Self(body)),
            Err(rejection @ JsonRejection::BytesRejection(_)) => {
                Err(json_error(rejection.status(), "That's more than this address accepts."))
            }
            Err(rejection) => Err(json_error(rejection.status(), "Expected JSON with the right fields.")),
        }
    }
}

/// A link in the format shared with the static site (links.json).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRecord<'a> {
    url: &'a str,
    title: &'a str,
    description: &'a str,
    category: &'a str,
    date_added: String,
    screenshot_name: &'a str,
    screenshot: &'a str,
    metadata: &'a std::collections::BTreeMap<String, String>,
}

impl<'a> From<&'a Link> for LinkRecord<'a> {
    fn from(link: &'a Link) -> Self {
        Self {
            url: &link.url,
            title: &link.title,
            description: &link.description,
            category: &link.category,
            date_added: iso_8601(link.date_added),
            screenshot_name: &link.screenshot_name,
            screenshot: &link.screenshot,
            metadata: &link.metadata,
        }
    }
}

/// A link as its owner sees it: the record plus its id.
#[derive(Serialize)]
pub struct OwnedLink<'a> {
    id: String,
    #[serde(flatten)]
    record: LinkRecord<'a>,
    /// Still waiting for its background capture.
    pending: bool,
}

impl<'a> OwnedLink<'a> {
    /// With previews off, links left in the queue aren't waiting for anything.
    pub fn new(link: &'a Link, previews_on: bool) -> Self {
        let pending = previews_on && link.capture_status.is_some();
        Self { id: link.id.to_hex(), record: link.into(), pending }
    }
}

/// "2026-09-27T13:04:14.313Z", as JavaScript writes dates.
fn iso_8601(date: DateTime) -> String {
    const FORMAT: &[BorrowedFormatItem<'_>] =
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(date.timestamp_millis()) * 1_000_000)
        .ok()
        .and_then(|date| date.format(FORMAT).ok())
        .unwrap_or_default()
}

/// Sends `prefix`, a JSON array of `items`, and `suffix`.
///
/// Every link carries its thumbnail, so a big page is many megabytes. Each
/// item is written out as it arrives from the database, so only a few are in
/// memory at a time. An error halfway breaks off the response, which the
/// browser sees as a failed download rather than as a shorter list.
pub fn stream_array<T, E>(
    prefix: &'static str,
    items: impl Stream<Item = Result<T, E>> + Send + 'static,
    to_json: impl Fn(&T) -> serde_json::Result<Vec<u8>> + Send + 'static,
    suffix: &'static str,
) -> Response
where
    T: Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let items = items.enumerate().map(move |(index, item)| {
        let json = to_json(&item.map_err(anyhow::Error::from)?)?;
        let separator: &[u8] = if index == 0 { b"" } else { b"," };
        anyhow::Ok(Bytes::from([separator, &json].concat()))
    });
    let edge = |text: &'static str| stream::iter([anyhow::Ok(Bytes::from_static(text.as_bytes()))]);
    let body = edge(prefix)
        .chain(edge("["))
        .chain(items)
        .chain(edge("]"))
        .chain(edge(suffix))
        .inspect_err(|error| tracing::error!("Sending links: {error:#}"));
    let json = HeaderValue::from_static("application/json; charset=utf-8");
    ([(header::CONTENT_TYPE, json)], Body::from_stream(body)).into_response()
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    async fn body(items: Vec<Result<u32, std::io::Error>>) -> Result<Bytes, axum::Error> {
        let response = stream_array("{\"links\":", stream::iter(items), serde_json::to_vec, "}");
        Ok(response.into_body().collect().await?.to_bytes())
    }

    #[tokio::test]
    async fn streams_valid_json() {
        assert_eq!(body(vec![]).await.unwrap(), "{\"links\":[]}");
        assert_eq!(body(vec![Ok(1), Ok(2), Ok(3)]).await.unwrap(), "{\"links\":[1,2,3]}");
    }

    #[tokio::test]
    async fn a_late_error_breaks_the_response() {
        assert!(body(vec![Ok(1), Err(std::io::Error::other("gone"))]).await.is_err());
    }

    #[test]
    fn dates_match_javascript() {
        assert_eq!(iso_8601(DateTime::from_millis(1_790_514_254_313)), "2026-09-27T13:04:14.313Z");
        assert_eq!(iso_8601(DateTime::from_millis(0)), "1970-01-01T00:00:00.000Z");
    }
}
