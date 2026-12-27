//! The session cookie, and extractors for who's logged in.

use std::{convert::Infallible, sync::Arc};

use axum::{extract::FromRequestParts, http::request::Parts};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};

use super::{App, client::Client, error::ErrorResponse};
use crate::{accounts::SESSION_LIFETIME, config::CookieSecure, error::Error, store::User};

const COOKIE: &str = "sid";

/// The session token, if the request has one. It may not be a valid one.
pub struct SessionToken(pub Option<String>);

/// The logged-in user, or None.
pub struct MaybeUser(pub Option<User>);

/// The logged-in user. Handlers that ask for this refuse everyone else.
pub struct CurrentUser(pub User);

impl FromRequestParts<Arc<App>> for SessionToken {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &Arc<App>) -> Result<Self, Infallible> {
        Ok(Self(CookieJar::from_headers(&parts.headers).get(COOKIE).map(|cookie| cookie.value().to_owned())))
    }
}

impl FromRequestParts<Arc<App>> for MaybeUser {
    type Rejection = ErrorResponse;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, ErrorResponse> {
        let Ok(SessionToken(token)) = SessionToken::from_request_parts(parts, app).await;
        Ok(Self(match token {
            Some(token) => app.accounts.by_session(&token).await?,
            None => None,
        }))
    }
}

impl FromRequestParts<Arc<App>> for CurrentUser {
    type Rejection = ErrorResponse;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, ErrorResponse> {
        let MaybeUser(user) = MaybeUser::from_request_parts(parts, app).await?;
        Ok(Self(user.ok_or(Error::LoginRequired)?))
    }
}

pub fn start(app: &App, client: &Client, token: String) -> CookieJar {
    let secure = match app.cookie_secure {
        CookieSecure::Auto => client.secure,
        CookieSecure::Always => true,
        CookieSecure::Never => false,
    };
    let lifetime = SESSION_LIFETIME.try_into().expect("fits");
    let cookie = Cookie::build((COOKIE, token)).path("/").http_only(true).secure(secure).same_site(SameSite::Lax);
    CookieJar::new().add(cookie.max_age(lifetime))
}

pub fn end() -> CookieJar {
    let mut expired = Cookie::build((COOKIE, "")).path("/").build();
    expired.make_removal();
    CookieJar::new().add(expired)
}
