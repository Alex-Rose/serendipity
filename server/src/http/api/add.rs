//! Add addresses: managing yours, and adding links through one.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
};
use serde::Serialize;

use super::links::NewLink;
use crate::{
    error::Error,
    http::{AppState, detached::detached, error::Result, json::JsonBody, session::CurrentUser},
};

#[derive(Serialize)]
pub struct Address {
    token: String,
}

#[derive(Serialize)]
struct Accepted {
    url: String,
    /// Whether a preview is on its way.
    queued: bool,
}

pub async fn address(State(app): AppState, CurrentUser(user): CurrentUser) -> Result<Json<Address>> {
    Ok(Json(Address { token: app.accounts.add_token(&user).await? }))
}

pub async fn replace_address(State(app): AppState, CurrentUser(user): CurrentUser) -> Result<Json<Address>> {
    Ok(Json(Address { token: app.accounts.replace_add_token(&user).await? }))
}

/// No session needed: knowing the token is what lets you add. It can't be
/// guessed, so adding is limited per page, not per IP address.
pub async fn add(
    State(app): AppState,
    Path(token): Path<String>,
    JsonBody(body): JsonBody<NewLink>,
) -> Result<impl IntoResponse> {
    let user = app.accounts.by_add_token(&token).await?.ok_or(Error::NotFound(
        "This address doesn't work any more. Get the current one from your links page.".into(),
    ))?;
    let links = app.links.clone();
    let link = detached(async move { links.add_queued(user.id, &body.url).await }).await?;
    let accepted = Accepted { queued: link.capture_status.is_some(), url: link.url };
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}
