use bson::{Bson, Document, doc, oid::ObjectId};
use futures_util::{AsyncRead, AsyncWriteExt, TryStreamExt};
use mongodb::bson;

use super::{Result, Store};

/// A stored full-size screenshot, read as it's sent rather than all at once.
pub struct Screenshot<R> {
    pub content_type: String,
    pub length: u64,
    pub content: R,
}

fn owned_by(user_id: ObjectId, name: &str) -> Document {
    doc! { "filename": name, "metadata.userId": user_id }
}

impl Store {
    pub async fn insert_screenshot(&self, user_id: ObjectId, name: &str, webp: &[u8]) -> Result<()> {
        self.insert_screenshot_as(user_id, name, webp, "image/webp").await
    }

    /// `content_type` is what it's served as.
    pub async fn insert_screenshot_as(
        &self,
        user_id: ObjectId,
        name: &str,
        image: &[u8],
        content_type: &str,
    ) -> Result<()> {
        let metadata = doc! { "userId": user_id, "contentType": content_type };
        let mut upload = self.screenshots.open_upload_stream(name).metadata(metadata).await?;
        upload.write_all(image).await?;
        // Nothing shows up under this name until the stream is closed.
        upload.close().await?;
        Ok(())
    }

    pub async fn screenshot(
        &self,
        user_id: ObjectId,
        name: &str,
    ) -> Result<Option<Screenshot<impl AsyncRead + Send + use<>>>> {
        let Some(file) = self.screenshots.find_one(owned_by(user_id, name)).await? else { return Ok(None) };
        let content_type = file.metadata.as_ref().and_then(|metadata| metadata.get_str("contentType").ok());
        Ok(Some(Screenshot {
            content_type: content_type.unwrap_or("application/octet-stream").to_owned(),
            length: file.length,
            content: self.screenshots.open_download_stream(file.id).await?,
        }))
    }

    /// Does nothing if `name` is empty: the link has no screenshot.
    pub async fn delete_screenshot(&self, user_id: ObjectId, name: &str) -> Result<()> {
        if name.is_empty() {
            return Ok(());
        }
        let files = self.screenshots.find(owned_by(user_id, name)).await?;
        let ids: Vec<Bson> = files.map_ok(|file| file.id).try_collect().await?;
        for id in ids {
            self.screenshots.delete(id).await?;
        }
        Ok(())
    }
}
