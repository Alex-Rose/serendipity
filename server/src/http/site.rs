//! The site's HTML pages and their assets, built by Vite into `dist/`.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::Context;
use axum::{
    Router,
    extract::{Path as UrlPath, State},
    http::{HeaderValue, Response, StatusCode, header},
    response::{Html, IntoResponse, Redirect},
};
use bytes::Bytes;
use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};

use super::{AppState, NOINDEX, error::Result, not_found, session::MaybeUser};
use crate::util::slug;

const NO_STORE: (header::HeaderName, HeaderValue) = (header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Landing,
    Manage,
    Add,
    Dashboard,
}

impl Page {
    const ALL: [Self; 4] = [Self::Landing, Self::Manage, Self::Add, Self::Dashboard];

    fn file(self) -> &'static str {
        match self {
            Self::Landing => "index.html",
            Self::Manage => "manage.html",
            Self::Add => "add.html",
            Self::Dashboard => "dashboard.html",
        }
    }
}

pub struct Site {
    dir: PathBuf,
    pages: HashMap<Page, Bytes>,
}

impl Site {
    /// Loads the pages into memory; there are four small ones.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let load = |page: Page| {
            let path = dir.join(page.file());
            let html = std::fs::read(&path)
                .with_context(|| format!("can't read {} (build the pages with `npm run build`)", path.display()))?;
            anyhow::Ok((page, Bytes::from(html)))
        };
        let pages = Page::ALL.into_iter().map(load).collect::<anyhow::Result<_>>()?;
        Ok(Self { dir: dir.to_owned(), pages })
    }

    fn page(&self, page: Page) -> Html<Bytes> {
        // Debug builds pick up changes from `npm run watch` without a restart.
        if cfg!(debug_assertions)
            && let Ok(html) = std::fs::read(self.dir.join(page.file()))
        {
            return Html(html.into());
        }
        Html(self.pages[&page].clone())
    }

    /// Scripts, styles and fonts. Their names contain a hash of their content,
    /// so a file never changes and browsers can keep it forever.
    pub fn assets<S: Clone + Send + Sync + 'static>(&self) -> Router<S> {
        let forever = |response: &Response<_>| {
            let found = response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED;
            found.then_some(HeaderValue::from_static("public, max-age=31536000, immutable"))
        };
        Router::new()
            .fallback_service(ServeDir::new(self.dir.join("assets")).append_index_html_on_directories(false))
            .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, forever))
    }
}

pub async fn landing(State(app): AppState, MaybeUser(user): MaybeUser) -> impl IntoResponse {
    match user {
        // Logged in: straight to your links.
        Some(_) => Redirect::to("/manage").into_response(),
        None => app.site.page(Page::Landing).into_response(),
    }
}

pub async fn manage(State(app): AppState, MaybeUser(user): MaybeUser) -> impl IntoResponse {
    match user {
        Some(_) => ([NO_STORE], app.site.page(Page::Manage)).into_response(),
        None => Redirect::to("/").into_response(),
    }
}

/// The secret "add a link" page. Unknown tokens get a plain 404, like any
/// other address.
pub async fn add(State(app): AppState, UrlPath(token): UrlPath<String>) -> Result<impl IntoResponse> {
    Ok(match app.accounts.by_add_token(&token).await? {
        Some(_) => ([NO_STORE, NOINDEX], app.site.page(Page::Add)).into_response(),
        None => not_found().into_response(),
    })
}

/// Shown whether or not the page exists; the script finds out which.
pub async fn dashboard(State(app): AppState, UrlPath(slug): UrlPath<String>) -> impl IntoResponse {
    if slug::is_valid(&slug) {
        ([NOINDEX], app.site.page(Page::Dashboard)).into_response()
    } else {
        not_found().into_response()
    }
}

/// The page finds its links relative to its address, which needs the slash.
pub async fn dashboard_without_slash(UrlPath(slug): UrlPath<String>) -> impl IntoResponse {
    if slug::is_valid(&slug) {
        (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, format!("/{slug}/"))]).into_response()
    } else {
        not_found().into_response()
    }
}
