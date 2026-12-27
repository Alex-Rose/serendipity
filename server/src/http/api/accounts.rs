use axum::{Json, extract::State, http::StatusCode, response::IntoResponse};
use serde::{Deserialize, Serialize};

use crate::{
    http::{
        AppState,
        client::Client,
        error::Result,
        json::JsonBody,
        session::{self, CurrentUser, SessionToken},
    },
    store::User,
};

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Credentials {
    username: String,
    password: String,
}

/// What people get to know about their own account.
#[derive(Serialize)]
pub struct Me {
    username: String,
    slug: String,
}

impl From<User> for Me {
    fn from(user: User) -> Self {
        Self { username: user.username, slug: user.slug }
    }
}

pub async fn register(
    State(app): AppState,
    client: Client,
    JsonBody(body): JsonBody<Credentials>,
) -> Result<impl IntoResponse> {
    client.limit(&app.register_limit)?;
    let new = app.accounts.register(&body.username, body.password).await?;
    Ok((StatusCode::CREATED, session::start(&app, &client, new.session_token), Json(Me::from(new.user))))
}

pub async fn login(
    State(app): AppState,
    client: Client,
    JsonBody(body): JsonBody<Credentials>,
) -> Result<impl IntoResponse> {
    client.limit(&app.login_limit)?;
    let login = app.accounts.login(&body.username, body.password).await?;
    Ok((session::start(&app, &client, login.session_token), Json(Me::from(login.user))))
}

pub async fn logout(State(app): AppState, SessionToken(token): SessionToken) -> Result<impl IntoResponse> {
    if let Some(token) = token {
        app.accounts.end_session(&token).await?;
    }
    Ok((StatusCode::NO_CONTENT, session::end()))
}

pub async fn me(CurrentUser(user): CurrentUser) -> Json<Me> {
    Json(user.into())
}
