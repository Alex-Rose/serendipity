use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime},
};

use bson::{Bson, DateTime, Document, RawDocumentBuf, doc, oid::ObjectId};
use futures_util::{Stream, TryStreamExt};
use mongodb::{bson, options::ReturnDocument};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Result, Store, is_duplicate_key, unless_duplicate};

/// Longer than any capture takes. A claim older than this lost its server.
const STALE_CLAIM: Duration = Duration::from_secs(10 * 60);

/// A saved link: the link record shared with the static site, plus its owner.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub user_id: ObjectId,
    pub url: String,
    /// See [`crate::util::web_url::key`]. Unique per user.
    pub url_key: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub date_added: DateTime,
    /// Name of the full-size screenshot, or "".
    pub screenshot_name: String,
    /// Small JPEG thumbnail as a data URI, or "".
    pub screenshot: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    /// Set while the link waits for its background capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_status: Option<CaptureStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_started_at: Option<DateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureStatus {
    Queued,
    Running,
}

/// The parts of a link that a capture fills in.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkContent {
    pub url: String,
    pub url_key: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub screenshot_name: String,
    pub screenshot: String,
    pub metadata: BTreeMap<String, String>,
}

impl Link {
    pub fn new(user_id: ObjectId, content: LinkContent) -> Self {
        Self {
            id: ObjectId::new(),
            user_id,
            url: content.url,
            url_key: content.url_key,
            title: content.title,
            description: content.description,
            category: content.category,
            date_added: DateTime::now(),
            screenshot_name: content.screenshot_name,
            screenshot: content.screenshot,
            metadata: content.metadata,
            capture_status: None,
            capture_started_at: None,
        }
    }
}

/// Changes a person makes to a link.
#[derive(Debug, Default)]
pub struct LinkEdit {
    pub title: Option<String>,
    pub description: Option<String>,
}

impl Store {
    /// The user's links, newest first, read as they're consumed.
    pub async fn links_of(&self, user_id: ObjectId) -> Result<impl Stream<Item = Result<Link>> + Send + use<>> {
        // Batches are 16 MB by default: with thumbnails, that's often everything
        // at once. Smaller ones keep memory use low.
        const BATCH: u32 = 50;
        self.links.find(doc! { "userId": user_id }).sort(doc! { "dateAdded": -1 }).batch_size(BATCH).await
    }

    /// Changes whenever anything in the user's links does. Thumbnails, by far
    /// the largest part, stay in the database: a new one always comes with a
    /// new `screenshotName`.
    pub async fn links_fingerprint(&self, user_id: ObjectId) -> Result<[u8; 32]> {
        let mut links = self
            .links
            .clone_with_type::<RawDocumentBuf>()
            .find(doc! { "userId": user_id })
            .sort(doc! { "dateAdded": -1 })
            .projection(doc! { "screenshot": 0, "userId": 0, "captureStatus": 0, "captureStartedAt": 0 })
            .await?;
        let mut hash = Sha256::new();
        while let Some(link) = links.try_next().await? {
            hash.update(link.as_bytes());
        }
        Ok(hash.finalize().into())
    }

    /// Whether the user has a link with this key, other than `except`.
    pub async fn has_link(&self, user_id: ObjectId, url_key: &str, except: Option<ObjectId>) -> Result<bool> {
        let mut filter = doc! { "userId": user_id, "urlKey": url_key };
        if let Some(id) = except {
            filter.insert("_id", doc! { "$ne": id });
        }
        Ok(self.links.count_documents(filter).limit(1).await? > 0)
    }

    /// Counts the user's links, those added within `period` if given, stopping at `limit`.
    pub async fn count_links(&self, user_id: ObjectId, period: Option<Duration>, limit: u64) -> Result<u64> {
        let mut filter = doc! { "userId": user_id };
        if let Some(period) = period {
            filter.insert("dateAdded", doc! { "$gte": DateTime::from_system_time(SystemTime::now() - period) });
        }
        self.links.count_documents(filter).limit(limit).await
    }

    /// False if the user already has a link with the same key.
    pub async fn insert_link(&self, link: &Link) -> Result<bool> {
        unless_duplicate(self.links.insert_one(link).await)
    }

    pub async fn edit_link(&self, user_id: ObjectId, id: ObjectId, edit: LinkEdit) -> Result<Option<Link>> {
        let mut changes = Document::new();
        if let Some(title) = edit.title {
            changes.insert("title", title);
        }
        if let Some(description) = edit.description {
            changes.insert("description", description);
        }
        self.links
            .find_one_and_update(doc! { "_id": id, "userId": user_id }, doc! { "$set": changes })
            .return_document(ReturnDocument::After)
            .await
    }

    pub async fn delete_link(&self, user_id: ObjectId, id: ObjectId) -> Result<Option<Link>> {
        self.links.find_one_and_delete(doc! { "_id": id, "userId": user_id }).await
    }

    // ---------- Background captures ----------

    /// Takes the oldest link waiting for a capture, or one whose capture never
    /// finished, and marks it as running. Atomic, so servers can share a queue.
    pub async fn claim_queued_link(&self) -> Result<Option<Link>> {
        let stale = DateTime::from_system_time(SystemTime::now() - STALE_CLAIM);
        self.links
            .find_one_and_update(
                doc! { "$or": [
                    { "captureStatus": "queued" },
                    { "captureStatus": "running", "captureStartedAt": { "$lt": stale } },
                ] },
                doc! { "$set": { "captureStatus": "running", "captureStartedAt": DateTime::now() } },
            )
            .sort(doc! { "dateAdded": 1 })
            .return_document(ReturnDocument::After)
            .await
    }

    /// Fills in a claimed link, keeping a title or description its owner typed
    /// in the meantime.
    pub async fn finish_claim(&self, claimed: &Link, content: &LinkContent) -> Result<ClaimOutcome> {
        // $literal: page content must never be read as an expression.
        let unless_edited = |field: &str, value: &str| {
            let current = format!("${field}");
            doc! { "$cond": [{ "$eq": [&current, ""] }, { "$literal": value }, &current] }
        };
        let metadata: Document = content.metadata.iter().map(|(k, v)| (k.clone(), Bson::from(v))).collect();
        let update = vec![
            doc! { "$set": {
                "url": { "$literal": &content.url },
                "urlKey": { "$literal": &content.url_key },
                "title": unless_edited("title", &content.title),
                "description": unless_edited("description", &content.description),
                "category": { "$literal": &content.category },
                "screenshotName": { "$literal": &content.screenshot_name },
                "screenshot": { "$literal": &content.screenshot },
                "metadata": { "$literal": metadata },
            } },
            doc! { "$unset": ["captureStatus", "captureStartedAt"] },
        ];
        match self.links.update_one(still_ours(claimed), update).await {
            Ok(result) if result.matched_count > 0 => Ok(ClaimOutcome::Saved),
            Ok(_) => Ok(ClaimOutcome::Lost),
            Err(error) if is_duplicate_key(&error) => Ok(ClaimOutcome::Duplicate),
            Err(error) => Err(error),
        }
    }

    /// Ends a claim, leaving the link as it is.
    pub async fn release_claim(&self, claimed: &Link) -> Result<()> {
        let update = doc! { "$unset": { "captureStatus": "", "captureStartedAt": "" } };
        self.links.update_one(still_ours(claimed), update).await?;
        Ok(())
    }

    /// Removes a claimed link that turned out to be saved already, unless its
    /// owner gave it a title or description: then it stays as it is.
    pub async fn discard_duplicate_claim(&self, claimed: &Link) -> Result<()> {
        let mut unedited = still_ours(claimed);
        unedited.extend(doc! { "title": "", "description": "" });
        if self.links.delete_one(unedited).await?.deleted_count == 0 {
            self.release_claim(claimed).await?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    Saved,
    /// The link was removed, or claimed again after a very slow capture.
    Lost,
    /// Another link has the same (final) URL.
    Duplicate,
}

fn still_ours(claimed: &Link) -> Document {
    doc! { "_id": claimed.id, "captureStatus": "running", "captureStartedAt": claimed.capture_started_at }
}
