use bson::{DateTime, doc, oid::ObjectId};
use mongodb::bson;
use serde::{Deserialize, Serialize};

use super::{Result, Store};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// SHA-256 of the cookie token, so a database leak doesn't leak live sessions.
    #[serde(rename = "_id")]
    pub id: String,
    pub user_id: ObjectId,
    pub expires_at: DateTime,
}

impl Store {
    pub async fn insert_session(&self, session: &Session) -> Result<()> {
        self.sessions.insert_one(session).await?;
        Ok(())
    }

    /// The session, unless it has expired.
    pub async fn session(&self, id: &str) -> Result<Option<Session>> {
        self.sessions.find_one(doc! { "_id": id, "expiresAt": { "$gt": DateTime::now() } }).await
    }

    pub async fn delete_session(&self, id: &str) -> Result<()> {
        self.sessions.delete_one(doc! { "_id": id }).await?;
        Ok(())
    }
}
