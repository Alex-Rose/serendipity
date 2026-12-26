//! Background captures, for links added without waiting for their preview.
//!
//! The queue lives in MongoDB, not in memory, so queued links survive a
//! restart and several instances can share the work. It's slow on purpose: one
//! link at a time per instance, with a pause after each, so a flood of added
//! links can't take over the server.

use std::time::Duration;

use tokio::time::{sleep, timeout};
use url::Url;

use super::{Captured, LinkService, log_failed_capture};
use crate::{
    error::Result,
    store::{ClaimOutcome, Link},
};

/// Pause after each capture before starting the next.
const PAUSE: Duration = Duration::from_secs(5);
/// With nothing to do, how often to look for work that another instance
/// queued, or that was left unfinished.
const POLL: Duration = Duration::from_secs(15);

impl LinkService {
    /// Works through the queue until cancelled. Returns right away when
    /// previews are off.
    pub async fn run_queue(&self) {
        if !self.previews_on() {
            return;
        }
        loop {
            match self.capture_next().await {
                Ok(true) => sleep(PAUSE).await,
                // Wait for a new link, but not forever.
                Ok(false) => _ = timeout(POLL, self.queued.notified()).await,
                Err(error) => {
                    tracing::error!("Capture queue: {error:#}");
                    sleep(POLL).await;
                }
            }
        }
    }

    /// Captures the oldest queued link. False if there was none.
    pub async fn capture_next(&self) -> Result<bool> {
        let Some(link) = self.store.claim_queued_link().await? else { return Ok(false) };
        self.capture_claimed(&link).await?;
        Ok(true)
    }

    async fn capture_claimed(&self, link: &Link) -> Result<()> {
        let captured = match Url::parse(&link.url) {
            Ok(url) => self.capture(link.user_id, &url, Some(link.id)).await,
            Err(error) => Some(Err(error.into())),
        };
        let content = match captured {
            Some(Ok(Captured::Content(content))) => content,
            Some(Ok(Captured::Duplicate)) => return Ok(self.store.discard_duplicate_claim(link).await?),
            // Keep the link with just its URL.
            Some(Err(error)) => {
                log_failed_capture(&error);
                return Ok(self.store.release_claim(link).await?);
            }
            None => return Ok(self.store.release_claim(link).await?),
        };

        let outcome = self.store.finish_claim(link, &content).await;
        if !matches!(outcome, Ok(ClaimOutcome::Saved)) {
            self.store.delete_screenshot(link.user_id, &content.screenshot_name).await?;
        }
        if outcome? == ClaimOutcome::Duplicate {
            self.store.discard_duplicate_claim(link).await?;
        }
        Ok(())
    }
}
