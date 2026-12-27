use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime},
};

use bson::{Bson, DateTime, Document, RawDocumentBuf, doc, oid::ObjectId};
use futures_util::{Stream, TryStreamExt};
use mongodb::{bson, options::ReturnDocument};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use super::{Store, is_duplicate_key, unless_duplicate};

type Result<T, E = mongodb::error::Error> = std::result::Result<T, E>;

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
    #[serde(default, deserialize_with = "text_values")]
    pub metadata: BTreeMap<String, String>,
    /// Set while the link waits for its background capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_status: Option<CaptureStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_started_at: Option<DateTime>,
}

/// The Node.js server could save values as it found them on the page, such as a
/// list of dates. One odd value mustn't make all of someone's links unreadable:
/// keep the text there is, and leave the rest out.
fn text_values<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error> {
    fn text(value: Bson) -> Option<String> {
        match value {
            Bson::String(text) => Some(text),
            Bson::Array(values) => values.into_iter().find_map(text),
            _ => None,
        }
    }
    let values = Option::<Document>::deserialize(deserializer)?.unwrap_or_default();
    Ok(values.into_iter().filter_map(|(name, value)| Some((name, text(value)?))).collect())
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

/// A preview made elsewhere (see `links::upload`): everything but the URL.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkPreview {
    pub title: String,
    pub description: String,
    pub category: String,
    pub metadata: BTreeMap<String, String>,
    pub screenshot_name: String,
    /// As a data URI.
    pub thumbnail: String,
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

    pub async fn link(&self, user_id: ObjectId, id: ObjectId) -> Result<Option<Link>> {
        self.links.find_one(doc! { "_id": id, "userId": user_id }).await
    }

    /// Fills in a link's preview, keeping a title or description its owner
    /// typed, and ends any capture it was waiting for. Returns the link as it
    /// was before, or None if it's gone.
    pub async fn set_preview(&self, user_id: ObjectId, id: ObjectId, preview: &LinkPreview) -> Result<Option<Link>> {
        let update = vec![
            doc! { "$set": {
                "title": unless_edited("title", &preview.title),
                "description": unless_edited("description", &preview.description),
                "category": { "$literal": &preview.category },
                "screenshotName": { "$literal": &preview.screenshot_name },
                "screenshot": { "$literal": &preview.thumbnail },
                "metadata": { "$literal": text_document(&preview.metadata) },
            } },
            doc! { "$unset": ["captureStatus", "captureStartedAt"] },
        ];
        self.links
            .find_one_and_update(doc! { "_id": id, "userId": user_id }, update)
            .return_document(ReturnDocument::Before)
            .await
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
        let metadata = text_document(&content.metadata);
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

/// For an update pipeline: `value`, unless the field already has some text,
/// which its owner typed. `$literal`: page content must never be read as an
/// expression.
fn unless_edited(field: &str, value: &str) -> Document {
    let current = format!("${field}");
    doc! { "$cond": [{ "$eq": [&current, ""] }, { "$literal": value }, &current] }
}

fn text_document(values: &BTreeMap<String, String>) -> Document {
    values.iter().map(|(name, value)| (name.clone(), Bson::from(value))).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_metadata_that_isnt_all_text() {
        let content = LinkContent {
            url: String::new(),
            url_key: String::new(),
            title: String::new(),
            description: String::new(),
            category: String::new(),
            screenshot_name: String::new(),
            screenshot: String::new(),
            metadata: BTreeMap::new(),
        };
        let mut link = bson::to_document(&Link::new(ObjectId::new(), content)).unwrap();
        let mut read = |metadata: Bson| {
            link.insert("metadata", metadata);
            bson::from_document::<Link>(link.clone()).unwrap().metadata
        };
        let odd = doc! { "author": "Ada", "published": ["2024-01-02", "x"], "updated": 5, "other": [{}], "none": null };
        let expected = [("author", "Ada"), ("published", "2024-01-02")].map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(read(odd.into()), BTreeMap::from(expected));
        assert!(read(Bson::Null).is_empty());
    }
}
