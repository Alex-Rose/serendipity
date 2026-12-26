//! Loads one page and collects what a preview needs.

use std::{pin::pin, time::Duration};

use anyhow::{Context, bail};
use chromiumoxide::{
    Page,
    cdp::{
        browser_protocol::{
            browser::BrowserContextId,
            network::{EventLoadingFailed, EventRequestWillBeSent, LoaderId, RequestId, ResourceType},
            page::{
                CaptureScreenshotFormat, CaptureScreenshotParams, EventJavascriptDialogOpening, EventLifecycleEvent,
                Frame, FrameId, GetFrameTreeParams, HandleJavaScriptDialogParams, NavigateParams, Viewport,
            },
        },
        js_protocol::runtime::EvaluateParams,
    },
};
use futures_util::{
    FutureExt, Stream, StreamExt,
    future::{FusedFuture, ready},
    stream::select,
};
use tokio::time::timeout;
use url::Url;

use super::{
    browser::{HEIGHT, RunningBrowser, WIDTH},
    category, details,
    load_tracker::{LoadTracker, SETTLE},
    page_data::{COLLECT, PageData},
};
use crate::preview::Preview;

const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

const THUMBNAIL_WIDTH: u32 = 400;
const SCREENSHOT_WIDTH: u32 = 1280;

pub async fn visit(browser: &RunningBrowser, context: BrowserContextId, url: &Url) -> anyhow::Result<Preview> {
    let page = browser.new_page(context).await?;
    page.enable_stealth_mode_with_agent(browser.user_agent()).await?;
    let _dialogs = dismiss_dialogs(&page).await?;

    load(&page, url).await?;

    let final_url = current_url(&page).await?;
    let data = collect(&page).await?;
    if data.is_bot_check() {
        bail!("the site showed a bot check");
    }
    let (category, node) = category::classify(&data.json_ld);
    Ok(Preview {
        url: final_url,
        title: data.title().to_owned(),
        description: data.description().to_owned(),
        category: category.to_owned(),
        metadata: details::details(&data, node),
        thumbnail: screenshot(&page, THUMBNAIL_WIDTH, CaptureScreenshotFormat::Jpeg, 70).await?,
        screenshot: screenshot(&page, SCREENSHOT_WIDTH, CaptureScreenshotFormat::Webp, 80).await?,
    })
}

/// Aborts its task when dropped.
struct Background(tokio::task::JoinHandle<()>);

impl Drop for Background {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A page is frozen while it shows an alert, so close them as they come.
async fn dismiss_dialogs(page: &Page) -> anyhow::Result<Background> {
    let mut dialogs = page.event_listener::<EventJavascriptDialogOpening>().await?;
    let page = page.clone();
    Ok(Background(tokio::spawn(async move {
        while dialogs.next().await.is_some() {
            _ = page.execute(HandleJavaScriptDialogParams::new(false)).await;
        }
    })))
}

/// Something that happens to the page while it loads.
enum Event {
    /// The main frame started loading a document.
    Requested(RequestId),
    Failed(RequestId, String),
    Lifecycle(LoaderId, String),
}

/// What happens to the page's main frame from now on.
async fn main_frame_events(page: &Page, frame: FrameId) -> anyhow::Result<impl Stream<Item = Event> + Unpin> {
    let this_frame = frame.clone();
    let requests = page.event_listener::<EventRequestWillBeSent>().await?.filter_map(move |event| {
        let is_document = event.r#type == Some(ResourceType::Document) && event.frame_id.as_ref() == Some(&this_frame);
        ready(is_document.then(|| Event::Requested(event.request_id.clone())))
    });
    let failures = page
        .event_listener::<EventLoadingFailed>()
        .await?
        .map(|event| Event::Failed(event.request_id.clone(), event.error_text.clone()));
    let lifecycle = page.event_listener::<EventLifecycleEvent>().await?.filter_map(move |event| {
        ready((event.frame_id == frame).then(|| Event::Lifecycle(event.loader_id.clone(), event.name.clone())))
    });
    Ok(select(requests, select(failures, lifecycle)))
}

/// Goes to `url` and waits for it to load, and then a little for it to settle.
async fn load(page: &Page, url: &Url) -> anyhow::Result<()> {
    let blank = main_frame(page).await?;
    let mut events = main_frame_events(page, blank.id).await?;
    let mut tracker = LoadTracker::new(blank.loader_id.inner().clone());
    let mut document = None;

    let loaded = async {
        // chromiumoxide only answers this once everything has loaded, and for
        // a page that can't be opened, not until it times out. So the events
        // decide, and this is just here to be sent.
        let mut navigation = pin!(page.execute(NavigateParams::new(url.as_str())).fuse());
        while !tracker.is_loaded() {
            let event = tokio::select! {
                event = events.next() => event.context("the page closed")?,
                _ = &mut navigation, if !navigation.is_terminated() => continue,
            };
            match event {
                Event::Requested(id) => document = Some(id),
                // Nothing came of it: no such site, or it's a download.
                Event::Failed(id, error) if !tracker.has_started() && document.as_ref() == Some(&id) => {
                    bail!("{error}")
                }
                Event::Failed(..) => {}
                Event::Lifecycle(loader, name) => tracker.observe(loader.inner(), &name),
            }
        }
        Ok(())
    };
    timeout(LOAD_TIMEOUT, loaded).await.context("the page didn't load in time")??;

    let settled = async {
        while !tracker.is_settled() {
            match events.next().await {
                Some(Event::Lifecycle(loader, name)) => tracker.observe(loader.inner(), &name),
                Some(_) => {}
                None => break,
            }
        }
    };
    _ = timeout(SETTLE, settled).await;
    Ok(())
}

async fn main_frame(page: &Page) -> anyhow::Result<Frame> {
    Ok(page.execute(GetFrameTreeParams::default()).await?.result.frame_tree.frame)
}

/// Asks the browser rather than the page, which could lie about it.
async fn current_url(page: &Page) -> anyhow::Result<Url> {
    let frame = main_frame(page).await?;
    let url = format!("{}{}", frame.url, frame.url_fragment.unwrap_or_default());
    Url::parse(&url).context("the page has no address")
}

async fn collect(page: &Page) -> anyhow::Result<PageData> {
    let collect = EvaluateParams::builder().expression(COLLECT).return_by_value(true).build();
    let json: String = page.evaluate_expression(collect.map_err(anyhow::Error::msg)?).await?.into_value()?;
    Ok(serde_json::from_str(&json)?)
}

/// Takes a picture of the visible part of the page, `width` pixels wide.
/// Chromium does the scaling and compression, so there's no need for an image
/// library, or for passing a large uncompressed picture around.
async fn screenshot(page: &Page, width: u32, format: CaptureScreenshotFormat, quality: i64) -> anyhow::Result<Vec<u8>> {
    let clip = Viewport {
        x: 0.0,
        y: 0.0,
        width: WIDTH.into(),
        height: HEIGHT.into(),
        scale: f64::from(width) / f64::from(WIDTH),
    };
    let params = CaptureScreenshotParams::builder().format(format).quality(quality).clip(clip).build();
    page.screenshot(params).await.context("taking a screenshot")
}
