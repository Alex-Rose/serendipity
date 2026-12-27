//! Rich link details: a title, description, category and screenshots.
//!
//! This is optional twice over. The rest of the server only sees the
//! [`Previewer`] trait and works without one:
//!
//! - `SERENDIPITY_CAPTURE=off` turns previews off when the server starts;
//! - building with `--no-default-features` leaves the implementation, and all
//!   the packages it needs, out of the program.

#[cfg(feature = "preview")]
mod chromium;

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use url::Url;

use crate::{config::PreviewConfig, util::address_guard::AddressGuard};

/// What a page looks like and says about itself.
#[derive(Debug, Clone)]
pub struct Preview {
    /// The page's address after any redirects.
    pub url: Url,
    pub title: String,
    pub description: String,
    /// "recipe", "movie", "article"... or "webpage".
    pub category: String,
    /// Details such as the author.
    pub metadata: BTreeMap<String, String>,
    /// Small JPEG.
    pub thumbnail: Vec<u8>,
    /// Large WebP.
    pub screenshot: Vec<u8>,
}

/// Called with the page's address once it has loaded (after any redirects),
/// before anything is read from it or pictured. False stops there: the page
/// isn't wanted, e.g. because it's saved already.
pub type Wanted<'a> = &'a (dyn Fn(&Url) -> BoxFuture<'a, anyhow::Result<bool>> + Send + Sync);

/// Something that can make a [`Preview`] of a page.
#[async_trait]
pub trait Previewer: Send + Sync {
    /// None if `wanted` turned the page down.
    async fn preview(&self, url: &Url, wanted: Wanted<'_>) -> anyhow::Result<Option<Preview>>;

    /// Stops and cleans up. Later calls to `preview` fail.
    async fn shutdown(&self) {}
}

/// The previewer this instance is configured to use, if any.
pub async fn from_config(
    config: Option<&PreviewConfig>,
    guard: AddressGuard,
) -> anyhow::Result<Option<Arc<dyn Previewer>>> {
    let Some(config) = config else {
        tracing::info!("Link previews are off (SERENDIPITY_CAPTURE)");
        return Ok(None);
    };
    #[cfg(feature = "preview")]
    {
        Ok(Some(Arc::new(chromium::ChromiumPreviewer::start(config.clone(), guard).await?)))
    }
    #[cfg(not(feature = "preview"))]
    {
        let _ = (config, guard);
        tracing::info!("Link previews are off (this build doesn't include them)");
        Ok(None)
    }
}
