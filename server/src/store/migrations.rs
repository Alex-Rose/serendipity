//! Brings data saved by older versions up to date.

use bson::{Document, doc, oid::ObjectId};
use futures_util::TryStreamExt;
use mongodb::{Database, bson};
use serde::Deserialize;
use url::Url;

use super::Result;
use crate::util::web_url;

pub async fn run(db: &Database) -> Result<()> {
    add_url_keys(db).await
}

/// Links saved before `urlKey` existed: add it, and drop the old exact-URL index.
async fn add_url_keys(db: &Database) -> Result<()> {
    #[derive(Deserialize)]
    struct Unkeyed {
        _id: ObjectId,
        url: String,
    }

    let links = db.collection::<Document>("links");
    let missing: Vec<Unkeyed> = links
        .clone_with_type::<Unkeyed>()
        .find(doc! { "urlKey": { "$exists": false } })
        .projection(doc! { "url": 1 })
        .await?
        .try_collect()
        .await?;
    for link in missing {
        let key = Url::parse(&link.url).map_or_else(|_| link.url.clone(), |url| web_url::key(&url));
        links.update_one(doc! { "_id": link._id }, doc! { "$set": { "urlKey": key } }).await?;
    }

    const OLD_INDEX: &str = "userId_1_url_1";
    // Listing fails when the collection doesn't exist yet: nothing to drop then.
    let indexes = links.list_index_names().await.unwrap_or_default();
    if indexes.iter().any(|name| name == OLD_INDEX) {
        links.drop_index(OLD_INDEX).await?;
    }
    Ok(())
}
