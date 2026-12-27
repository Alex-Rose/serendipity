//! The whole server, short of Chromium, against a real MongoDB:
//!
//!     docker run -d --rm -p 127.0.0.1:27017:27017 mongo:7
//!     cargo test -- --include-ignored
//!
//! Set `TEST_MONGODB` to use one elsewhere. Each test gets its own database.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use http_body_util::BodyExt;
use mongodb::{
    Client,
    bson::{Document, doc},
};
use serde_json::{Value, json};
use serendipity_server::{
    config::{Config, CookieSecure},
    http::{App, Site, router},
    links::LinkService,
    preview::{Preview, Previewer, Wanted},
    store::Store,
    util::{address_guard::AddressGuard, client_address::TrustProxy, token},
};
use tower::ServiceExt;
use url::Url;

/// Makes up previews. "/fail" can't be loaded, "/redirect" leads to "/target",
/// and "/slow" takes a while.
#[derive(Default)]
struct FakePreviewer {
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl Previewer for FakePreviewer {
    async fn preview(&self, url: &Url, wanted: Wanted<'_>) -> anyhow::Result<Option<Preview>> {
        self.seen.lock().unwrap().push(url.to_string());
        let url = match url.path() {
            "/fail" => anyhow::bail!("no such page"),
            "/redirect" => url.join("/target")?,
            _ => url.clone(),
        };
        if url.path() == "/slow" {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !wanted(&url).await? {
            return Ok(None);
        }
        Ok(Some(Preview {
            title: format!("Title of {}", url.path()),
            description: "$title is not an expression".into(),
            category: "article".into(),
            metadata: [("author".to_owned(), "Ada".to_owned())].into(),
            thumbnail: b"jpeg".to_vec(),
            screenshot: vec![7; 300_000],
            url,
        }))
    }
}

struct Server {
    router: Router,
    links: Arc<LinkService>,
    previewer: Arc<FakePreviewer>,
    db: mongodb::Database,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&self.body)))
    }

    #[track_caller]
    fn expect(self, status: u16) -> Self {
        assert_eq!(self.status.as_u16(), status, "{}", String::from_utf8_lossy(&self.body));
        self
    }
}

/// A person with a browser: remembers the session cookie.
#[derive(Clone)]
struct Person {
    router: Router,
    cookie: String,
    slug: String,
}

async fn start(previews: bool) -> Server {
    let base = std::env::var("TEST_MONGODB").unwrap_or_else(|_| "mongodb://localhost:27017".into());
    let name = format!("serendipity-test-{}", token::generate::<9>());
    let uri = format!("{base}/{name}");
    let db = Client::with_uri_str(&uri).await.unwrap().database(&name);

    // A database from before `urlKey` existed, to check that it's migrated.
    db.collection::<Document>("links")
        .insert_one(doc! { "url": "https://www.example.com/old/", "userId": mongodb::bson::oid::ObjectId::new() })
        .await
        .unwrap();

    let site = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(site.join("assets")).unwrap();
    for page in ["index", "manage", "add", "dashboard"] {
        std::fs::write(site.join(format!("{page}.html")), page).unwrap();
    }
    std::fs::write(site.join("assets/a-123.js"), "js").unwrap();

    let config = Config {
        port: 0,
        mongodb_uri: uri.clone(),
        site_dir: site,
        trust_proxy: TrustProxy::parse("loopback").unwrap(),
        cookie_secure: CookieSecure::Auto,
        allow_private_urls: false,
        preview: None,
    };
    let store = Store::connect(&uri).await.unwrap();
    let previewer = Arc::new(FakePreviewer::default());
    let optional = previews.then(|| previewer.clone() as Arc<dyn Previewer>);
    let links = Arc::new(LinkService::new(store.clone(), AddressGuard::new(false), optional));
    let app = App::new(&config, store, links.clone(), Site::load(&config.site_dir).unwrap());
    let peer: SocketAddr = "127.0.0.1:9".parse().unwrap();
    Server { router: router(app).layer(MockConnectInfo(peer)), links, previewer, db }
}

impl Server {
    async fn sign_up(&self, username: &str) -> Person {
        let mut person = Person { router: self.router.clone(), cookie: String::new(), slug: String::new() };
        let account = json!({ "username": username, "password": "hunter22" });
        let reply = person.post("/api/register", account).await.expect(201);
        let cookie = reply.headers["set-cookie"].to_str().unwrap();
        person.cookie = cookie.split(';').next().unwrap().to_owned();
        person.slug = reply.json()["slug"].as_str().unwrap().to_owned();
        person
    }

    fn stranger(&self) -> Person {
        Person { router: self.router.clone(), cookie: String::new(), slug: String::new() }
    }

    /// Only runs when the test passed; a failed test leaves its data to look at.
    async fn clean_up(self) {
        std::fs::remove_dir_all(std::env::temp_dir().join(self.db.name())).unwrap();
        self.db.drop().await.unwrap();
    }
}

impl Person {
    async fn send(&self, method: Method, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Reply {
        let mut request = Request::builder().method(method).uri(path).header("host", "example.com");
        if !self.cookie.is_empty() {
            request = request.header("cookie", &self.cookie);
        }
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self.router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        Reply { status: parts.status, headers: parts.headers, body }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(Method::GET, path, &[], None).await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.send(Method::POST, path, &[], Some(body)).await
    }

    async fn save(&self, url: &str) -> Reply {
        self.post("/api/links", json!({ "url": url })).await
    }

    async fn links(&self) -> Vec<Value> {
        self.get("/api/links").await.expect(200).json().as_array().unwrap().clone()
    }

    async fn add_path(&self) -> String {
        let address = self.get("/api/add-address").await.expect(200).json();
        format!("/api/add/{}", address["token"].as_str().unwrap())
    }
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn accounts() {
    let server = start(true).await;
    let ada = server.sign_up(" Ada ").await;
    assert_eq!(ada.get("/api/me").await.expect(200).json(), json!({ "username": "ada", "slug": ada.slug }));

    let stranger = server.stranger();
    stranger.get("/api/me").await.expect(401);
    stranger.get("/api/links").await.expect(401);
    stranger.post("/api/register", json!({ "username": "ADA", "password": "hunter22" })).await.expect(409);
    stranger.post("/api/register", json!({ "username": "a", "password": "hunter22" })).await.expect(400);
    stranger.post("/api/register", json!({ "username": "bob", "password": "1234" })).await.expect(400);
    stranger.post("/api/register", json!({})).await.expect(400);

    stranger.post("/api/login", json!({ "username": "ada", "password": "wrong" })).await.expect(401);
    stranger.post("/api/login", json!({ "username": "nobody", "password": "hunter22" })).await.expect(401);
    let login = json!({ "username": "Ada", "password": "hunter22" });
    let reply = stranger.post("/api/login", login.clone()).await.expect(200);
    let cookie = reply.headers["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax") && !cookie.contains("Secure"), "{cookie}");
    let https = [("x-forwarded-proto", "https")];
    let reply = stranger.send(Method::POST, "/api/login", &https, Some(login)).await.expect(200);
    assert!(reply.headers["set-cookie"].to_str().unwrap().contains("Secure"));

    ada.send(Method::POST, "/api/logout", &[], None).await.expect(204);
    ada.get("/api/me").await.expect(401);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn logins_are_rate_limited_per_address() {
    let server = start(true).await;
    let stranger = server.stranger();
    let login = || Some(json!({ "username": "nobody", "password": "x" }));
    let from = |ip| [("x-forwarded-for", ip)];
    for _ in 0..20 {
        stranger.send(Method::POST, "/api/login", &from("192.0.2.1"), login()).await.expect(401);
    }
    let reply = stranger.send(Method::POST, "/api/login", &from("192.0.2.1"), login()).await.expect(429);
    assert!(reply.headers.contains_key("retry-after"));
    stranger.send(Method::POST, "/api/login", &from("192.0.2.2"), login()).await.expect(401);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn refuses_cross_site_changes() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let body = || Some(json!({ "url": "https://1.1.1.1/" }));
    ada.send(Method::POST, "/api/links", &[("origin", "https://evil.example")], body()).await.expect(403);
    ada.send(Method::POST, "/api/logout", &[("origin", "https://evil.example")], None).await.expect(403);
    ada.send(Method::POST, "/api/links", &[("origin", "https://example.com")], body()).await.expect(201);

    let form = Request::post("/api/links").header("cookie", &ada.cookie).body(Body::from("url=https://1.1.1.1/2"));
    let response = server.router.clone().oneshot(form.unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    ada.post("/api/links", json!({ "url": "x".repeat(20_000) })).await.expect(413);
    ada.post("/api/links", json!({ "url": 5 })).await.expect(422);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn saves_edits_and_removes_links() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let bob = server.sign_up("bob").await;

    let reply = ada.save("https://1.1.1.1/a").await.expect(201).json();
    assert_eq!(reply.get("warning"), None);
    let link = &reply["link"];
    assert_eq!(link["title"], "Title of /a");
    assert_eq!(link["category"], "article");
    assert_eq!(link["metadata"], json!({ "author": "Ada" }));
    assert_eq!(link["screenshot"], "data:image/jpeg;base64,anBlZw==");
    assert_eq!(link["pending"], false);
    assert_eq!(ada.links().await, std::slice::from_ref(link));

    // The same page, or one that leads to it.
    ada.save("http://www.1.1.1.1/a/#x").await.expect(400); // not a real host
    ada.save("http://1.1.1.1/a/#x").await.expect(409);
    ada.save("https://1.1.1.1/target").await.expect(201);
    ada.save("https://1.1.1.1/redirect").await.expect(409);
    bob.save("https://1.1.1.1/a").await.expect(201);
    for bad in ["", "nope", "ftp://1.1.1.1/", "http://127.0.0.1/", "http://localhost:27017/", "http://169.254.169.254/"]
    {
        ada.save(bad).await.expect(400);
    }

    // A page that can't be loaded is saved anyway.
    let failed = ada.save("https://1.1.1.1/fail").await.expect(201).json();
    assert!(failed["warning"].is_string());
    assert_eq!(failed["link"]["title"], "");

    let path = format!("/api/links/{}", link["id"].as_str().unwrap());
    let edit = json!({ "title": format!("  New {}", "x".repeat(400)) });
    let edited = ada.send(Method::PATCH, &path, &[], Some(edit.clone())).await.expect(200).json();
    assert_eq!(edited["title"].as_str().unwrap().len(), 300);
    assert_eq!(edited["description"], link["description"]);
    ada.send(Method::PATCH, &path, &[], Some(json!({}))).await.expect(400);
    bob.send(Method::PATCH, &path, &[], Some(edit)).await.expect(404);

    bob.send(Method::DELETE, &path, &[], None).await.expect(204);
    assert_eq!(ada.links().await.len(), 3);
    let files = server.db.collection::<Document>("screenshots.files");
    assert_eq!(files.count_documents(doc! {}).await.unwrap(), 3);
    ada.send(Method::DELETE, &path, &[], None).await.expect(204);
    assert_eq!(ada.links().await.len(), 2);
    assert_eq!(files.count_documents(doc! {}).await.unwrap(), 2);
    ada.send(Method::DELETE, "/api/links/nonsense", &[], None).await.expect(204);

    let reservations = server.db.collection::<Document>("addReservations");
    assert_eq!(reservations.count_documents(doc! {}).await.unwrap(), 0);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn pages_are_public_to_whoever_has_the_address() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let stranger = server.stranger();
    let path = format!("/{}/links.json", ada.slug);
    assert_eq!(stranger.get(&path).await.expect(200).json(), json!({ "version": 1, "links": [] }));
    ada.save("https://1.1.1.1/a").await.expect(201);
    ada.save("https://1.1.1.1/b").await.expect(201);

    let reply = stranger.get(&path).await.expect(200);
    let links = reply.json()["links"].as_array().unwrap().clone();
    assert_eq!((links.len(), &links[0]["title"]), (2, &json!("Title of /b")));
    assert_eq!(links[0].get("id"), None);
    assert_eq!(reply.headers["x-robots-tag"], "noindex");
    assert_eq!(reply.headers["referrer-policy"], "no-referrer");

    // Only sent again once something has changed.
    let etag = [("if-none-match", reply.headers["etag"].to_str().unwrap())];
    assert!(stranger.send(Method::GET, &path, &etag, None).await.expect(304).body.is_empty());
    let id = ada.links().await[1]["id"].as_str().unwrap().to_owned();
    ada.send(Method::PATCH, &format!("/api/links/{id}"), &[], Some(json!({ "title": "x" }))).await.expect(200);
    stranger.send(Method::GET, &path, &etag, None).await.expect(200);

    let name = links[0]["screenshotName"].as_str().unwrap();
    let reply = stranger.get(&format!("/{}/screenshots/{name}", ada.slug)).await.expect(200);
    assert_eq!(reply.body, vec![7; 300_000]);
    assert_eq!(reply.headers["content-type"], "image/webp");
    assert_eq!(reply.headers["content-length"], "300000");
    stranger.get(&format!("/{}/screenshots/other.webp", ada.slug)).await.expect(404);
    stranger.get("/no-such-page/links.json").await.expect(404);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn reads_links_with_odd_metadata() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    ada.save("https://1.1.1.1/a").await.expect(201);
    let links = server.db.collection::<Document>("links");
    links.update_many(doc! {}, doc! { "$set": { "metadata": { "published": ["2024-01-02"], "x": 1 } } }).await.unwrap();
    assert_eq!(ada.links().await[0]["metadata"], json!({ "published": "2024-01-02" }));
    let public = ada.get(&format!("/{}/links.json", ada.slug)).await.expect(200).json();
    assert_eq!(public["links"].as_array().unwrap().len(), 1);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn site_pages() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let stranger = server.stranger();
    assert_eq!(stranger.get("/").await.expect(200).body, b"index");
    assert_eq!(ada.get("/").await.expect(303).headers["location"], "/manage");
    assert_eq!(stranger.get("/manage").await.expect(303).headers["location"], "/");
    let manage = ada.get("/manage").await.expect(200);
    assert_eq!(manage.headers["cache-control"], "no-store");
    assert!(manage.headers["content-security-policy"].to_str().unwrap().contains("script-src 'self';"));

    assert_eq!(stranger.get("/amber-orbit-tulip").await.expect(301).headers["location"], "/amber-orbit-tulip/");
    assert_eq!(stranger.get("/amber-orbit-tulip/").await.expect(200).body, b"dashboard");
    let asset = stranger.get("/assets/a-123.js").await.expect(200);
    assert!(asset.headers["cache-control"].to_str().unwrap().contains("immutable"));
    let missing = stranger.get("/assets/b.js").await.expect(404);
    assert!(!missing.headers.contains_key("cache-control"));
    for path in ["/nope", "/a/b/c", "/assets/../index.html", "/add/short", "/api/nope"] {
        stranger.get(path).await.expect(404);
    }

    ada.get("/manage/").await.expect(200);
    ada.get("/api/me/").await.expect(200);

    let add_page = ada.add_path().await.replace("/api", "");
    stranger.get(&format!("{add_page}/")).await.expect(200);
    assert_eq!(stranger.get(&add_page).await.expect(200).body, b"add");
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn add_addresses_and_the_queue() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let stranger = server.stranger();
    let path = ada.add_path().await;
    assert_eq!(path, ada.add_path().await, "stays the same");
    let add = async |page: &str| stranger.post(&path, json!({ "url": format!("https://1.1.1.1/{page}") })).await;

    assert_eq!(add("a").await.expect(202).json(), json!({ "url": "https://1.1.1.1/a", "queued": true }));
    add("a").await.expect(409);
    for page in ["target", "redirect", "fail", "edited"] {
        add(page).await.expect(202);
    }
    let links = ada.links().await;
    assert!(links.iter().all(|link| link["pending"] == true && link["title"] == ""));
    let edited = links.iter().find(|link| link["url"] == "https://1.1.1.1/edited").unwrap();
    let edit = Some(json!({ "title": "Mine" }));
    ada.send(Method::PATCH, &format!("/api/links/{}", edited["id"].as_str().unwrap()), &[], edit).await.expect(200);

    while server.links.capture_next().await.unwrap() {}
    let links = ada.links().await;
    let find = |page: &str| links.iter().find(|link| link["url"] == format!("https://1.1.1.1/{page}"));
    assert_eq!(links.len(), 4);
    assert!(links.iter().all(|link| link["pending"] == false));
    assert_eq!(find("a").unwrap()["title"], "Title of /a");
    assert_eq!(find("a").unwrap()["description"], "$title is not an expression");
    assert_eq!(find("a").unwrap()["metadata"], json!({ "author": "Ada" }));
    assert_eq!(find("fail").unwrap()["title"], "");
    assert_eq!(find("edited").unwrap()["title"], "Mine", "keeps what the owner typed");
    assert_ne!(find("edited").unwrap()["screenshot"], "");
    assert!(find("redirect").is_none(), "the same as /target");

    ada.send(Method::POST, "/api/add-address/replace", &[], None).await.expect(200);
    add("late").await.expect(404);
    assert_ne!(path, ada.add_path().await);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn works_without_previews() {
    let server = start(false).await;
    let ada = server.sign_up("ada").await;
    let reply = ada.save("https://1.1.1.1/a").await.expect(201).json();
    assert_eq!((&reply["link"]["title"], reply.get("warning")), (&json!(""), None));
    assert_eq!(reply["link"]["category"], "webpage");
    let path = ada.add_path().await;
    let reply = ada.post(&path, json!({ "url": "https://1.1.1.1/b" })).await.expect(202).json();
    assert_eq!(reply["queued"], false);
    assert!(ada.links().await.iter().all(|link| link["pending"] == false));

    // Left over from when previews were still on.
    let links = server.db.collection::<Document>("links");
    links.update_many(doc! {}, doc! { "$set": { "captureStatus": "queued" } }).await.unwrap();
    assert!(ada.links().await.iter().all(|link| link["pending"] == false));
    tokio::time::timeout(Duration::from_secs(1), server.links.run_queue()).await.expect("no queue to run");
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn takes_previews_made_elsewhere() {
    // Previews are off here: a local client can still fill them in.
    let server = start(false).await;
    let ada = server.sign_up("ada").await;
    let bob = server.sign_up("bob").await;
    let link = ada.save("https://1.1.1.1/a").await.expect(201).json()["link"].clone();
    let path = format!("/api/links/{}/preview", link["id"].as_str().unwrap());
    let put = async |person: &Person, body: Value| person.send(Method::PUT, &path, &[], Some(body)).await;

    let jpeg = format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(b"\xff\xd8\xff a jpeg"));
    // Bigger than other requests may be.
    let webp = BASE64_STANDARD.encode([b"RIFF\0\0\0\0WEBP".as_slice(), &[7; 300_000]].concat());
    let preview = json!({
        "title": "A title", "description": "About it", "category": "article",
        "metadata": { "author": "Ada" }, "thumbnail": jpeg, "screenshot": webp,
        "url": "https://elsewhere.example/", // ignored: a link keeps its address
    });
    let updated = put(&ada, preview.clone()).await.expect(200).json();
    assert_eq!((&updated["title"], &updated["category"]), (&json!("A title"), &json!("article")));
    assert_eq!((&updated["url"], &updated["screenshot"]), (&link["url"], &json!(jpeg)));
    assert_eq!(updated["metadata"], json!({ "author": "Ada" }));
    let name = updated["screenshotName"].as_str().unwrap().to_owned();
    assert!(name.starts_with("1-1-1-1-a-") && name.ends_with(".webp"), "{name}");
    let picture = ada.get(&format!("/{}/screenshots/{name}", ada.slug)).await.expect(200);
    assert_eq!((picture.headers["content-type"].to_str().unwrap(), picture.body.len()), ("image/webp", 300_012));

    // Another one replaces it, and its file; what the owner typed stays.
    let edit = json!({ "title": "Mine" });
    ada.send(Method::PATCH, &format!("/api/links/{}", link["id"].as_str().unwrap()), &[], Some(edit)).await.expect(200);
    let png = BASE64_STANDARD.encode(b"\x89PNG\r\n\x1a\n a png");
    let again = put(&ada, json!({ "title": "Theirs", "thumbnail": jpeg, "screenshot": png })).await.expect(200).json();
    assert_eq!((&again["title"], &again["category"]), (&json!("Mine"), &json!("webpage")));
    assert!(again["screenshotName"].as_str().unwrap().ends_with(".png"));
    let files = server.db.collection::<Document>("screenshots.files");
    assert_eq!(files.count_documents(doc! {}).await.unwrap(), 1);

    // Only for the owner, and only real pictures.
    put(&bob, preview.clone()).await.expect(404);
    put(&server.stranger(), preview.clone()).await.expect(401);
    ada.send(Method::PUT, "/api/links/nonsense/preview", &[], Some(preview)).await.expect(404);
    let svg = format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode("<svg onload=alert(1)>"));
    put(&ada, json!({ "thumbnail": svg })).await.expect(400);
    put(&ada, json!({ "thumbnail": jpeg, "screenshot": BASE64_STANDARD.encode("<html>") })).await.expect(400);
    put(&ada, json!({ "thumbnail": jpeg, "metadata": { "author": 5 } })).await.expect(422);
    assert_eq!(files.count_documents(doc! {}).await.unwrap(), 1);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn an_uploaded_preview_ends_the_wait_for_a_capture() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let path = ada.add_path().await;
    ada.post(&path, json!({ "url": "https://1.1.1.1/a" })).await.expect(202);
    let link = ada.links().await[0].clone();
    assert_eq!(link["pending"], true);

    let jpeg = format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(b"\xff\xd8\xff a jpeg"));
    let path = format!("/api/links/{}/preview", link["id"].as_str().unwrap());
    let body = json!({ "title": "From elsewhere", "thumbnail": jpeg });
    let updated = ada.send(Method::PUT, &path, &[], Some(body)).await.expect(200).json();
    assert_eq!((&updated["pending"], &updated["screenshotName"]), (&json!(false), &json!("")));
    assert!(!server.links.capture_next().await.unwrap(), "nothing left to capture");
    assert_eq!(ada.links().await[0]["title"], "From elsewhere");
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn limits_links_added_per_hour() {
    let server = start(false).await;
    let ada = server.sign_up("ada").await;
    let owner = server.db.collection::<Document>("users").find_one(doc! {}).await.unwrap().unwrap();
    let now = mongodb::bson::DateTime::now();
    let link =
        |n: i32| doc! { "userId": owner.get_object_id("_id").unwrap(), "urlKey": n.to_string(), "dateAdded": now };
    server.db.collection::<Document>("links").insert_many((0..99).map(link)).await.unwrap();
    ada.save("https://1.1.1.1/100").await.expect(201);
    let reply = ada.save("https://1.1.1.1/101").await.expect(429).json();
    assert!(reply["error"].as_str().unwrap().contains("last hour"));
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn finishes_saving_when_the_browser_leaves() {
    let server = start(true).await;
    let ada = server.sign_up("ada").await;
    let loading = async {
        while server.previewer.seen.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        _ = ada.save("https://1.1.1.1/slow") => panic!("should still be loading"),
        () = loading => {} // Drops the request, as when a browser disconnects.
    }
    assert_eq!(ada.links().await.len(), 0);
    let saved = async {
        while ada.links().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), saved).await.expect("saved anyway");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reservations = server.db.collection::<Document>("addReservations");
    assert_eq!(reservations.count_documents(doc! {}).await.unwrap(), 0);
    server.clean_up().await;
}

#[tokio::test]
#[ignore = "needs MongoDB"]
async fn migrates_links_without_a_key() {
    let server = start(false).await;
    let old = server.db.collection::<Document>("links").find_one(doc! {}).await.unwrap().unwrap();
    assert_eq!(old.get_str("urlKey").unwrap(), "example.com/old");
    server.clean_up().await;
}
