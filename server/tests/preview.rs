//! Link previews, with a real Chromium and a small website made for it.
//!
//!     cargo test --test preview -- --include-ignored
//!
//! `SERENDIPITY_CHROMIUM` and `SERENDIPITY_CHROMIUM_SANDBOX` work as they do
//! for the server.
#![cfg(feature = "preview")]

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect},
    routing::get,
};
use serendipity_server::{
    config::PreviewConfig,
    preview::{self, Preview, Previewer, Wanted},
    util::address_guard::AddressGuard,
};
use tokio::{net::TcpListener, time::Instant};

/// These pages put what they noticed about the browser in their title.
const PAGES: [(&str, &str); 10] = [
    (
        "/article",
        r#"<title>Page</title><meta property="og:title" content="An article"><meta name="description" content="About it">
        <script type="application/ld+json">{"@type":"Article","author":{"name":"Ada \ud83d"},"datePublished":"2026-01-02T03:04:05Z"}</script>"#,
    ),
    ("/moves-on", "<title>Before</title><script>location = '/article'</script>"),
    ("/alerts", "<title>Alerts</title><script>alert(1); confirm(2)</script>"),
    ("/bot-check", "<title>Just a moment...</title>"),
    ("/own-globals", "<title>Broken</title><script>var plugins = 1, getParameter = 2; document.title = 'Works'</script>"),
    (
        "/webgl",
        "<title>None</title><script>
        const gl = document.createElement('canvas').getContext('webgl');
        if (gl) try { document.title = 'Version ' + gl.getParameter(gl.VERSION) } catch (e) { document.title = 'Broken' }
        </script>",
    ),
    (
        "/device",
        "<script>document.title = [navigator.maxTouchPoints, 'ontouchstart' in window, screen.orientation.type,
        navigator.webdriver, typeof chrome, /Headless/.test(navigator.userAgent), innerWidth].join()</script>",
    ),
    (
        "/changed-builtins",
        "<title>Prototype</title><script>
        Array.prototype.toJSON = String.prototype.toJSON = () => 'x'; JSON.stringify = () => 'y'</script>",
    ),
    ("/leads-to-a-file", "<title>File</title><script>location = '/file'</script>"),
    ("/saves-files", "<title>Saves files</title><a href=/file download>x</a><script>document.links[0].click()</script>"),
];

async fn website() -> String {
    let file = async || ([(header::CONTENT_DISPOSITION, "attachment; filename=serendipity-test-download")], "x");
    let mut router = Router::new()
        .route("/file", get(file))
        .route("/redirect", get(async || Redirect::to("/article")))
        .fallback(async || StatusCode::NOT_FOUND.into_response());
    for (path, html) in PAGES {
        router = router.route(path, get(async move || Html(html)));
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async { axum::serve(listener, router).await });
    format!("http://{address}")
}

/// Wants every page.
const ANY: Wanted<'static> = &|_| Box::pin(async { Ok(true) });

async fn previewer(allow_private: bool) -> Arc<dyn Previewer> {
    let sandbox = std::env::var("SERENDIPITY_CHROMIUM_SANDBOX").map_or(true, |value| value != "off");
    let chromium = std::env::var_os("SERENDIPITY_CHROMIUM").map(Into::into);
    let config = PreviewConfig { concurrency: 3, chromium, sandbox };
    preview::from_config(Some(&config), AddressGuard::new(allow_private)).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chromium"]
async fn previews() {
    let site = website().await;
    let previewer = previewer(true).await;
    let preview = async |path: &str| -> anyhow::Result<Preview> {
        let start = Instant::now();
        let preview = previewer.preview(&format!("{site}{path}").parse().unwrap(), ANY).await.map(Option::unwrap);
        println!("{path}: {:?} {:?}", start.elapsed(), preview.as_ref().map(|preview| &preview.title));
        preview
    };
    let title = async |path: &str| preview(path).await.unwrap().title;

    let article = preview("/article").await.unwrap();
    assert_eq!((article.title.as_str(), article.description.as_str()), ("An article", "About it"));
    assert_eq!(article.category, "article");
    assert_eq!(article.metadata["author"], "Ada \u{fffd}");
    assert_eq!(article.metadata["published"], "2026-01-02");
    assert!(article.thumbnail.starts_with(b"\xff\xd8\xff"), "a JPEG");
    assert!(article.screenshot.starts_with(b"RIFF") && article.screenshot[8..].starts_with(b"WEBP"));

    // Redirects, from the server and from a script.
    for path in ["/redirect", "/moves-on"] {
        assert_eq!(preview(path).await.unwrap().url.path(), "/article", "{path}");
    }

    // A page that isn't wanted is turned down once it's loaded, at its final address.
    let not_article: Wanted = &|url| {
        let is_article = url.path() == "/article";
        Box::pin(async move { Ok(!is_article) })
    };
    let redirect = format!("{site}/redirect").parse().unwrap();
    assert!(previewer.preview(&redirect, not_article).await.unwrap().is_none());

    // The browser looks normal, and doesn't get in the page's way.
    assert_eq!(title("/device").await, "0,false,landscape-primary,false,object,false,1920");
    assert_eq!(title("/own-globals").await, "Works");
    assert_ne!(title("/webgl").await, "Broken");
    assert_eq!(title("/changed-builtins").await, "Prototype");
    assert_eq!(title("/alerts").await, "Alerts");

    // What can't be previewed fails quickly, rather than when time runs out.
    let start = Instant::now();
    for path in ["/file", "/leads-to-a-file", "/bot-check"] {
        assert!(preview(path).await.is_err(), "{path}");
    }
    assert!(previewer.preview(&"http://127.0.0.1:9999/".parse().unwrap(), ANY).await.is_err());
    assert!(start.elapsed() < Duration::from_secs(10));

    assert_eq!(title("/saves-files").await, "Saves files");
    if let Some(home) = std::env::home_dir() {
        assert!(!home.join("Downloads/serendipity-test-download").exists(), "a page saved a file");
    }

    previewer.shutdown().await;
    assert!(preview("/article").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chromium"]
async fn cant_reach_private_addresses() {
    let site = website().await;
    let previewer = previewer(false).await;
    assert!(previewer.preview(&format!("{site}/article").parse().unwrap(), ANY).await.is_err());
    previewer.shutdown().await;
}
