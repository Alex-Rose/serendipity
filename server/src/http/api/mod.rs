//! The JSON API, under `/api`. See README.md for the list of endpoints.

mod accounts;
mod add;
mod links;

use std::sync::Arc;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    routing::{get, patch, post, put},
};

use super::{App, error::json_error};
use crate::links::SCREENSHOT_MAX;

/// Everything but preview uploads is tiny.
const BODY_MAX: usize = 16 * 1024;
/// A screenshot in base64 is a third bigger, and there's a thumbnail too.
const PREVIEW_BODY_MAX: usize = SCREENSHOT_MAX / 3 * 4 + 512 * 1024;

pub fn routes() -> Router<Arc<App>> {
    let routes = [
        ("/register", post(accounts::register)),
        ("/login", post(accounts::login)),
        ("/logout", post(accounts::logout)),
        ("/me", get(accounts::me)),
        ("/links", get(links::list).post(links::add)),
        ("/links/{id}", patch(links::edit).delete(links::remove)),
        ("/links/{id}/preview", put(links::upload_preview).layer(DefaultBodyLimit::max(PREVIEW_BODY_MAX))),
        ("/add-address", get(add::address)),
        ("/add-address/replace", post(add::replace_address)),
        ("/add/{token}", post(add::add)),
    ];
    // Each also works with a slash at the end.
    let router = routes.into_iter().fold(Router::new(), |router, (path, handler)| {
        router.route(path, handler.clone()).route(&format!("{path}/"), handler)
    });
    router.fallback(async || json_error(StatusCode::NOT_FOUND, "Not found.")).layer(DefaultBodyLimit::max(BODY_MAX))
}
