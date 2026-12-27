//! Saving, editing and removing links.

mod limits;
mod queue;
mod upload;

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context;
use base64::{Engine, prelude::BASE64_STANDARD};
use bson::{DateTime, oid::ObjectId};
use futures_util::future::BoxFuture;
use mongodb::bson;
use tokio::sync::Notify;
use url::Url;

pub use self::upload::{SCREENSHOT_MAX, Upload};
use crate::{
    error::{Error, Result},
    preview::{Preview, Previewer},
    store::{CaptureStatus, Link, LinkContent, LinkEdit, Store},
    util::{address_guard::AddressGuard, text::clip, web_url},
};

const TITLE_MAX: usize = 300;
const DESCRIPTION_MAX: usize = 1000;

const ALREADY_SAVED: Error = Error::Conflict(std::borrow::Cow::Borrowed("That link is already on your page."));

pub struct LinkService {
    store: Store,
    guard: AddressGuard,
    /// None when previews are off: links are then saved with just their URL.
    previewer: Option<Arc<dyn Previewer>>,
    /// Wakes the capture queue when there's something new in it.
    queued: Notify,
}

/// A link that was just saved.
pub struct Added {
    pub link: Link,
    /// Something its owner should know, e.g. that it has no preview.
    pub warning: Option<&'static str>,
}

/// What came of trying to capture a page.
enum Captured {
    Content(LinkContent),
    /// The page redirected to a link that's already saved.
    Duplicate,
}

impl LinkService {
    pub fn new(store: Store, guard: AddressGuard, previewer: Option<Arc<dyn Previewer>>) -> Self {
        Self { store, guard, previewer, queued: Notify::new() }
    }

    pub fn previews_on(&self) -> bool {
        self.previewer.is_some()
    }

    /// Saves a link with its preview, which takes as long as the page takes to
    /// load. If it can't be loaded the link is saved anyway: saving shouldn't
    /// depend on someone else's website.
    pub async fn add(&self, user_id: ObjectId, url: &str) -> Result<Added> {
        self.with_reservation(user_id, async {
            let url = self.check_new_url(user_id, url).await?;
            let mut warning = None;
            let content = match self.capture(user_id, &url, None).await {
                None => bare_content(&url),
                Some(Ok(Captured::Content(content))) => content,
                Some(Ok(Captured::Duplicate)) => return Err(ALREADY_SAVED),
                Some(Err(error)) => {
                    log_failed_capture(&error);
                    warning =
                        Some("Saved, but the page couldn't be loaded for a preview. You can give it a title yourself.");
                    bare_content(&url)
                }
            };

            let link = Link::new(user_id, content);
            match self.store.insert_link(&link).await {
                Ok(true) => Ok(Added { link, warning }),
                not_saved => {
                    self.store.delete_screenshot(user_id, &link.screenshot_name).await?;
                    not_saved?;
                    Err(ALREADY_SAVED)
                }
            }
        })
        .await
    }

    /// Saves a link right away and leaves its preview for later, if previews
    /// are on.
    pub async fn add_queued(&self, user_id: ObjectId, url: &str) -> Result<Link> {
        self.with_reservation(user_id, async {
            let url = self.check_new_url(user_id, url).await?;
            let mut link = Link::new(user_id, bare_content(&url));
            link.capture_status = self.previews_on().then_some(CaptureStatus::Queued);
            if !self.store.insert_link(&link).await? {
                return Err(ALREADY_SAVED);
            }
            self.queued.notify_one();
            Ok(link)
        })
        .await
    }

    pub async fn edit(
        &self,
        user_id: ObjectId,
        id: &str,
        title: Option<&str>,
        description: Option<&str>,
    ) -> Result<Link> {
        if title.is_none() && description.is_none() {
            return Err(Error::Invalid("Nothing to change.".into()));
        }
        let edit = LinkEdit {
            title: title.map(|title| clip(title, TITLE_MAX)),
            description: description.map(|description| clip(description, DESCRIPTION_MAX)),
        };
        let link = match ObjectId::parse_str(id) {
            Ok(id) => self.store.edit_link(user_id, id, edit).await?,
            Err(_) => None,
        };
        link.ok_or(Error::NotFound("That link isn't on your page any more.".into()))
    }

    /// Fine if it's already gone.
    pub async fn remove(&self, user_id: ObjectId, id: &str) -> Result<()> {
        let Ok(id) = ObjectId::parse_str(id) else { return Ok(()) };
        if let Some(link) = self.store.delete_link(user_id, id).await? {
            self.store.delete_screenshot(user_id, &link.screenshot_name).await?;
        }
        Ok(())
    }

    /// Checks a URL someone wants to save: a public web address that's not on
    /// their page yet.
    async fn check_new_url(&self, user_id: ObjectId, url: &str) -> Result<Url> {
        let url = web_url::parse(url)
            .ok_or(Error::Invalid("That doesn't look like a web address. It should start with https://".into()))?;
        if !self.guard.allows(&url).await {
            let message = "Couldn't find a public website at that address. Check the link and try again.";
            return Err(Error::Invalid(message.into()));
        }
        if self.store.has_link(user_id, &web_url::key(&url), None).await? {
            return Err(ALREADY_SAVED);
        }
        Ok(url)
    }

    /// Previews the page and stores its screenshot. None when previews are off.
    ///
    /// `link_id` is the link being captured if it's saved already, so it isn't
    /// taken for a duplicate of itself.
    async fn capture(
        &self,
        user_id: ObjectId,
        url: &Url,
        link_id: Option<ObjectId>,
    ) -> Option<anyhow::Result<Captured>> {
        let previewer = self.previewer.as_ref()?;
        // Checked before the page is read, so a duplicate costs no screenshots.
        let wanted = |final_url: &Url| -> BoxFuture<'_, anyhow::Result<bool>> {
            let key = web_url::key(final_url);
            let same_page = key == web_url::key(url);
            Box::pin(async move { Ok(same_page || !self.store.has_link(user_id, &key, link_id).await?) })
        };
        let captured = async {
            let Some(preview) = previewer.preview(url, &wanted).await? else { return Ok(Captured::Duplicate) };
            let name = format!("{}-{}.webp", web_url::file_slug(&preview.url), DateTime::now().timestamp_millis());
            self.store
                .insert_screenshot(user_id, &name, &preview.screenshot)
                .await
                .context("storing the screenshot")?;
            Ok(Captured::Content(content_of(preview, name)))
        };
        Some(captured.await)
    }
}

/// Just the URL, for when there's no preview (yet).
fn bare_content(url: &Url) -> LinkContent {
    LinkContent {
        url: url.to_string(),
        url_key: web_url::key(url),
        title: String::new(),
        description: String::new(),
        category: "webpage".into(),
        screenshot_name: String::new(),
        screenshot: String::new(),
        metadata: BTreeMap::new(),
    }
}

fn content_of(preview: Preview, screenshot_name: String) -> LinkContent {
    LinkContent {
        title: clip(&preview.title, TITLE_MAX),
        description: clip(&preview.description, DESCRIPTION_MAX),
        category: preview.category,
        screenshot_name,
        screenshot: format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(&preview.thumbnail)),
        metadata: preview.metadata,
        ..bare_content(&preview.url)
    }
}

fn log_failed_capture(error: &anyhow::Error) {
    // Without the URL: what people save is their business.
    tracing::warn!("Capture failed: {error:#}");
}
