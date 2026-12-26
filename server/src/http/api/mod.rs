//! The JSON API, under `/api`. See README.md for the list of endpoints.

mod accounts;
mod add;
mod links;

use std::sync::Arc;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    routing::{get, patch, post},
};

use super::{App, error::json_error};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/register", post(accounts::register))
        .route("/login", post(accounts::login))
        .route("/logout", post(accounts::logout))
        .route("/me", get(accounts::me))
        .route("/links", get(links::list).post(links::add))
        .route("/links/{id}", patch(links::edit).delete(links::remove))
        .route("/add-address", get(add::address))
        .route("/add-address/replace", post(add::replace_address))
        .route("/add/{token}", post(add::add))
        .fallback(async || json_error(StatusCode::NOT_FOUND, "Not found."))
        .layer(DefaultBodyLimit::max(16 * 1024))
}
