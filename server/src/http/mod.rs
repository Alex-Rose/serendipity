//! The web server: routes, and everything that's about HTTP rather than about
//! links or accounts.

mod api;
mod client;
mod detached;
mod error;
mod guard;
mod json;
mod public;
mod server;
mod session;
mod site;

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware,
    routing::get,
};
use tower_http::set_header::SetResponseHeaderLayer;

pub use self::{server::serve, site::Site};
use crate::{
    accounts::AccountService,
    config::{Config, CookieSecure},
    links::LinkService,
    store::Store,
    util::{client_address::TrustProxy, rate_limit::RateLimiter},
};

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
    img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

const NOINDEX: (HeaderName, HeaderValue) =
    (HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex"));

/// What request handlers work with, shared between all of them.
pub struct App {
    accounts: AccountService,
    links: Arc<LinkService>,
    store: Store,
    site: Site,
    trust_proxy: TrustProxy,
    cookie_secure: CookieSecure,
    register_limit: RateLimiter,
    login_limit: RateLimiter,
}

type AppState = axum::extract::State<Arc<App>>;

impl App {
    pub fn new(config: &Config, store: Store, links: Arc<LinkService>, site: Site) -> Self {
        const MINUTE: Duration = Duration::from_secs(60);
        Self {
            accounts: AccountService::new(store.clone()),
            links,
            store,
            site,
            trust_proxy: config.trust_proxy.clone(),
            cookie_secure: config.cookie_secure,
            register_limit: RateLimiter::new(10, 60 * MINUTE),
            login_limit: RateLimiter::new(20, 15 * MINUTE),
        }
    }
}

pub fn router(app: App) -> Router {
    let app = Arc::new(app);
    let set = |name, value| SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value));
    Router::new()
        .nest("/api", api::routes().layer(middleware::from_fn_with_state(app.clone(), guard::same_origin_json)))
        .nest_service("/assets", app.site.assets())
        .route("/", get(site::landing))
        .route("/manage", get(site::manage))
        .route("/manage/", get(site::manage))
        .route("/add/{token}", get(site::add))
        .route("/add/{token}/", get(site::add))
        .route("/{slug}", get(site::dashboard_without_slash))
        .route("/{slug}/", get(site::dashboard))
        .route("/{slug}/links.json", get(public::links))
        .route("/{slug}/screenshots/{name}", get(public::screenshot))
        .fallback(async || not_found())
        // Page addresses are secret: never send them to the sites people open.
        .layer(set(header::REFERRER_POLICY, "no-referrer"))
        .layer(set(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(set(header::CONTENT_SECURITY_POLICY, CSP))
        .with_state(app)
}

fn not_found() -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "Not found")
}
