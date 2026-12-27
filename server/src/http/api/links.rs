//! The logged-in user's links.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    http::{
        AppState,
        detached::detached,
        error::Result,
        json::{JsonBody, OwnedLink, stream_array},
        session::CurrentUser,
    },
    links::Upload,
};

#[derive(Deserialize)]
pub struct NewLink {
    #[serde(default)]
    pub url: String,
}

#[derive(Deserialize)]
pub struct Edit {
    title: Option<String>,
    description: Option<String>,
}

/// A preview made elsewhere: a link record's fields, plus the screenshot file
/// (see `links::upload`).
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PreviewUpload {
    title: String,
    description: String,
    category: String,
    metadata: BTreeMap<String, String>,
    /// `data:image/jpeg;base64,...`, as a link record's `screenshot`.
    thumbnail: String,
    /// The full-size screenshot file, base64-encoded.
    screenshot: Option<String>,
}

#[derive(Serialize)]
struct Added<'a> {
    link: OwnedLink<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<&'static str>,
}

pub async fn list(State(app): AppState, CurrentUser(user): CurrentUser) -> Result<Response> {
    let links = app.store.links_of(user.id).await?;
    let previews_on = app.links.previews_on();
    Ok(stream_array("", links, move |link| serde_json::to_vec(&OwnedLink::new(link, previews_on)), ""))
}

pub async fn add(
    State(app): AppState,
    CurrentUser(user): CurrentUser,
    JsonBody(body): JsonBody<NewLink>,
) -> Result<Response> {
    let links = app.links.clone();
    let added = detached(async move { links.add(user.id, &body.url).await }).await?;
    let body = Added { link: OwnedLink::new(&added.link, app.links.previews_on()), warning: added.warning };
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

pub async fn edit(
    State(app): AppState,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
    JsonBody(body): JsonBody<Edit>,
) -> Result<Response> {
    let link = app.links.edit(user.id, &id, body.title.as_deref(), body.description.as_deref()).await?;
    Ok(Json(OwnedLink::new(&link, app.links.previews_on())).into_response())
}

pub async fn upload_preview(
    State(app): AppState,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
    JsonBody(body): JsonBody<PreviewUpload>,
) -> Result<Response> {
    let upload = Upload {
        title: body.title,
        description: body.description,
        category: body.category,
        metadata: body.metadata,
        thumbnail: body.thumbnail,
        screenshot: body.screenshot,
    };
    let links = app.links.clone();
    let link = detached(async move { links.upload_preview(user.id, &id, upload).await }).await?;
    Ok(Json(OwnedLink::new(&link, app.links.previews_on())).into_response())
}

pub async fn remove(
    State(app): AppState,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let links = app.links.clone();
    detached(async move { links.remove(user.id, &id).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}
