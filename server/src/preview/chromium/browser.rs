//! Runs Chromium only while it's needed.
//!
//! Starting Chromium takes far longer, and more memory, than opening a page in
//! one that's running. So captures share a browser, which starts with the first
//! one and closes when there hasn't been any for a while. Each capture gets
//! its own browser context (like an incognito window), so pages share no
//! cookies, cache or storage.

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, anyhow};
use chromiumoxide::{
    Browser, BrowserConfig, Page,
    cdp::browser_protocol::{
        browser::{BrowserContextId, SetDownloadBehaviorBehavior, SetDownloadBehaviorParams},
        network::SetUserAgentOverrideParams,
        target::{CreateBrowserContextParams, CreateTargetParams},
    },
    handler::viewport::Viewport,
};
use futures_util::StreamExt;
use tempfile::TempDir;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep_until, timeout},
};

use super::stealth;

/// How long an unused browser stays open.
const IDLE: Duration = Duration::from_secs(60);
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// For any single command to the browser, page loads included.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// chromiumoxide's default arguments, without --disable-default-apps and
/// --disable-component-extensions-with-background-pages.
const DEFAULT_ARGS: [(&str, &[&str]); 22] = [
    ("disable-background-networking", &[]),
    ("enable-features", &["NetworkService", "NetworkServiceInProcess"]),
    ("disable-background-timer-throttling", &[]),
    ("disable-backgrounding-occluded-windows", &[]),
    ("disable-breakpad", &[]),
    ("disable-client-side-phishing-detection", &[]),
    ("disable-dev-shm-usage", &[]),
    ("disable-features", &["TranslateUI"]),
    ("disable-hang-monitor", &[]),
    ("disable-ipc-flooding-protection", &[]),
    ("disable-popup-blocking", &[]),
    ("disable-prompt-on-repost", &[]),
    ("disable-renderer-backgrounding", &[]),
    ("disable-sync", &[]),
    ("force-color-profile", &["srgb"]),
    ("metrics-recording-only", &[]),
    ("no-first-run", &[]),
    ("enable-automation", &[]),
    ("password-store", &["basic"]),
    ("use-mock-keychain", &[]),
    ("enable-blink-features", &["IdleDetection"]),
    ("lang", &["en_US"]),
];

pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;

pub struct BrowserPool {
    chromium: PathBuf,
    sandbox: bool,
    proxy: SocketAddr,
    current: Arc<Mutex<Option<Slot>>>,
}

/// The running browser, and when it was last asked for.
struct Slot {
    browser: Arc<RunningBrowser>,
    last_used: Instant,
}

impl BrowserPool {
    pub fn new(chromium: Option<PathBuf>, sandbox: bool, proxy: SocketAddr) -> anyhow::Result<Self> {
        let chromium = match chromium {
            Some(path) if path.exists() => path,
            Some(path) => return Err(anyhow!("SERENDIPITY_CHROMIUM: there's no {}", path.display())),
            None => chromiumoxide::detection::default_executable(Default::default()).map_err(|_| {
                anyhow!(
                    "Chromium isn't installed, or not where it's usually found. Install it, set \
                     SERENDIPITY_CHROMIUM to its path, or turn link previews off with SERENDIPITY_CAPTURE=off"
                )
            })?,
        };
        Ok(Self { chromium, sandbox, proxy, current: Arc::default() })
    }

    /// The running browser, started if there's none (or if it crashed).
    pub async fn get(&self) -> anyhow::Result<Arc<RunningBrowser>> {
        let mut current = self.current.lock().await;
        if let Some(slot) = current.as_mut().filter(|slot| slot.browser.is_healthy()) {
            slot.last_used = Instant::now();
            return Ok(slot.browser.clone());
        }
        let browser = Arc::new(RunningBrowser::launch(&self.chromium, self.sandbox, self.proxy).await?);
        // An unhealthy one is replaced, and closes once nobody uses it.
        *current = Some(Slot { browser: browser.clone(), last_used: Instant::now() });
        tokio::spawn(close_when_idle(Arc::downgrade(&self.current), Arc::downgrade(&browser)));
        Ok(browser)
    }

    pub async fn close(&self) {
        let slot = self.current.lock().await.take();
        if let Some(process) = slot.and_then(|slot| Arc::into_inner(slot.browser)).and_then(|mut b| b.process.take()) {
            process.stop().await;
        }
    }
}

async fn close_when_idle(current: Weak<Mutex<Option<Slot>>>, browser: Weak<RunningBrowser>) {
    let mut check_at = Instant::now() + IDLE;
    loop {
        sleep_until(check_at).await;
        let Some(current) = current.upgrade() else { return };
        let mut current = current.lock().await;
        // Another browser has taken its place: that one has its own task.
        let Some(slot) = current.as_mut().filter(|slot| std::ptr::eq(Arc::as_ptr(&slot.browser), browser.as_ptr()))
        else {
            return;
        };
        // More than one reference: a capture is using it.
        if Arc::strong_count(&slot.browser) > 1 {
            slot.last_used = Instant::now();
        }
        check_at = slot.last_used + IDLE;
        if check_at <= Instant::now() {
            tracing::debug!("Closing the idle browser");
            *current = None;
            return;
        }
    }
}

/// A Chromium process. Dropping the last reference closes it.
pub struct RunningBrowser {
    /// Only None once it's closing.
    process: Option<Process>,
    /// What pages are told about the browser (see stealth.rs).
    user_agent: SetUserAgentOverrideParams,
    /// Cleared when the browser is gone or stops answering.
    healthy: Arc<AtomicBool>,
}

struct Process {
    browser: Browser,
    /// Chromium's files; removed with it.
    profile: TempDir,
}

impl RunningBrowser {
    async fn launch(chromium: &PathBuf, sandbox: bool, proxy: SocketAddr) -> anyhow::Result<Self> {
        let profile = tempfile::Builder::new().prefix("serendipity-chromium-").tempdir()?;
        let viewport = Viewport { width: WIDTH, height: HEIGHT, is_landscape: true, ..Default::default() };
        let mut config = BrowserConfig::builder()
            .chrome_executable(chromium)
            .user_data_dir(profile.path())
            .window_size(WIDTH, HEIGHT)
            .viewport(viewport)
            .request_timeout(COMMAND_TIMEOUT)
            .respect_https_errors()
            // chromiumoxide's own arguments, but for those that make
            // Chromium different from an ordinary one (as the stealth
            // plugin's defaultArgs evasion did). It always adds
            // --disable-extensions, which chrome-headless-shell ignores.
            .disable_default_args()
            .args(DEFAULT_ARGS)
            // Chrome may try https:// first, which can be a different page.
            .disable_https_first()
            .arg(("disable-blink-features", "AutomationControlled"))
            // Everything goes through the proxy, localhost included (which
            // Chromium otherwise connects to directly), and WebRTC may not
            // make its own UDP connections around it.
            .arg(("proxy-server", format!("http://{proxy}").as_str()))
            .arg(("proxy-bypass-list", "<-loopback>"))
            .arg("force-webrtc-ip-handling-policy")
            .arg(("webrtc-ip-handling-policy", "disable_non_proxied_udp"));
        if !sandbox {
            config = config.no_sandbox();
        }
        let config = config.build().map_err(|message| anyhow!(message))?;
        let (browser, mut events) = Browser::launch(config).await.context("starting Chromium")?;

        // The connection to the browser only makes progress while this runs.
        let healthy = Arc::new(AtomicBool::new(true));
        let still_healthy = healthy.clone();
        tokio::spawn(async move {
            while let Some(event) = events.next().await {
                if let Err(error) = event {
                    tracing::debug!("Lost the browser: {error}");
                    break;
                }
            }
            still_healthy.store(false, Ordering::Relaxed);
        });

        let process = Process { browser, profile };
        let user_agent = match process.browser.user_agent().await {
            Ok(user_agent) => stealth::user_agent_override(&user_agent),
            Err(error) => {
                process.stop().await;
                return Err(error).context("talking to Chromium");
            }
        };
        Ok(Self { process: Some(process), user_agent, healthy })
    }

    fn browser(&self) -> &Browser {
        &self.process.as_ref().expect("only taken when nobody uses it any more").browser
    }

    fn is_healthy(&self) -> bool {
        self.healthy.load(Ordering::Relaxed)
    }

    pub fn user_agent(&self) -> &SetUserAgentOverrideParams {
        &self.user_agent
    }

    pub async fn new_context(&self) -> anyhow::Result<BrowserContextId> {
        let context = self.browser().create_browser_context(CreateBrowserContextParams::default()).await;
        let context = self.note_health(context).context("opening a browser context")?;
        // Pages must not be able to put files on the server's disk.
        let mut downloads = SetDownloadBehaviorParams::new(SetDownloadBehaviorBehavior::Deny);
        downloads.browser_context_id = Some(context.clone());
        self.note_health(self.browser().execute(downloads).await).context("turning off downloads")?;
        Ok(context)
    }

    pub async fn new_page(&self, context: BrowserContextId) -> anyhow::Result<Page> {
        let mut target = CreateTargetParams::new("about:blank");
        target.browser_context_id = Some(context);
        self.note_health(self.browser().new_page(target).await).context("opening a page")
    }

    pub async fn dispose_context(&self, context: BrowserContextId) {
        if let Err(error) = self.note_health(self.browser().dispose_browser_context(context).await) {
            tracing::warn!("Couldn't close a page, so the browser will be restarted: {error}");
        }
    }

    /// These commands don't depend on the page, so if one fails the browser is
    /// in trouble: the next capture gets a new one.
    fn note_health<T>(&self, result: chromiumoxide::Result<T>) -> chromiumoxide::Result<T> {
        if result.is_err() {
            self.healthy.store(false, Ordering::Relaxed);
        }
        result
    }
}

impl Drop for RunningBrowser {
    fn drop(&mut self) {
        // Closing takes a moment and `drop` can't wait, so a task does it.
        if let (Some(process), Ok(runtime)) = (self.process.take(), tokio::runtime::Handle::try_current()) {
            runtime.spawn(process.stop());
        }
    }
}

impl Process {
    /// Asks Chromium to close, and kills it if it doesn't.
    async fn stop(mut self) {
        let closed = timeout(CLOSE_GRACE, async {
            self.browser.close().await.ok()?;
            self.browser.wait().await.ok()
        });
        if !matches!(closed.await, Ok(Some(_))) {
            _ = self.browser.kill().await;
        }
        drop(self.profile);
    }
}
