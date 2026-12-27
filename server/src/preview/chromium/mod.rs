//! Previews made by loading the page in a headless Chromium.
//!
//! - [`browser`]: starts Chromium when it's needed and stops it when it isn't;
//! - [`egress_proxy`]: the only way out for it, so pages can't reach private addresses;
//! - [`visit`]: loads one page and collects what a preview needs;
//! - [`stealth`]: makes the browser look like an ordinary desktop Chrome;
//! - [`load_tracker`], [`page_data`], [`category`], [`details`]: the parts of
//!   that which don't need a browser, and are tested without one.

mod browser;
mod category;
mod details;
mod egress_proxy;
mod load_tracker;
mod page_data;
mod stealth;
mod visit;

use std::time::Duration;

use anyhow::{Context, bail};
use async_trait::async_trait;
use tokio::{sync::Semaphore, time::timeout};
use tokio_util::sync::CancellationToken;
use url::Url;

use self::browser::BrowserPool;
use super::{Preview, Previewer, Wanted};
use crate::{config::PreviewConfig, util::address_guard::AddressGuard};

/// The longest a capture may take once it's its turn, whatever the page does.
const DEADLINE: Duration = Duration::from_secs(60);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

pub struct ChromiumPreviewer {
    browsers: BrowserPool,
    guard: AddressGuard,
    /// Pages take a lot of memory, so only so many are open at once. Others wait.
    slots: Semaphore,
    concurrency: u32,
    stopping: CancellationToken,
}

impl ChromiumPreviewer {
    pub async fn start(config: PreviewConfig, guard: AddressGuard) -> anyhow::Result<Self> {
        let proxy = egress_proxy::start(guard).await.context("starting the egress proxy")?;
        let concurrency = u32::try_from(config.concurrency)?;
        Ok(Self {
            browsers: BrowserPool::new(config.chromium, config.sandbox, proxy)?,
            guard,
            slots: Semaphore::new(config.concurrency),
            concurrency,
            stopping: CancellationToken::new(),
        })
    }

    async fn capture(&self, url: &Url, wanted: Wanted<'_>) -> anyhow::Result<Option<Preview>> {
        let browser = self.browsers.get().await?;
        let context = browser.new_context().await?;
        let wanted = async |final_url: &Url| {
            // The proxy already guarantees this; checked again in case it's bypassed somehow.
            if !self.guard.allows(final_url).await {
                bail!("the page led to an address that isn't public");
            }
            wanted(final_url).await
        };
        let preview = timeout(DEADLINE, visit::visit(&browser, context.clone(), url, wanted)).await;
        // Closes the page and any popups, and forgets its cookies and cache.
        browser.dispose_context(context).await;
        preview.context("the page took too long")?
    }
}

#[async_trait]
impl Previewer for ChromiumPreviewer {
    async fn preview(&self, url: &Url, wanted: Wanted<'_>) -> anyhow::Result<Option<Preview>> {
        let _slot = self.slots.acquire().await?;
        let preview = self.stopping.run_until_cancelled(self.capture(url, wanted)).await;
        preview.context("the server is stopping")?
    }

    async fn shutdown(&self) {
        self.stopping.cancel();
        // All slots being free means that nothing uses the browser any more.
        let idle = timeout(SHUTDOWN_GRACE, self.slots.acquire_many(self.concurrency)).await;
        self.browsers.close().await;
        self.slots.close();
        drop(idle);
    }
}
