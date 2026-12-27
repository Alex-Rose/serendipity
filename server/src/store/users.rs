use bson::{DateTime, Document, doc, oid::ObjectId};
use mongodb::{bson, options::ReturnDocument};
use serde::{Deserialize, Serialize};

use super::{Result, Store, unless_duplicate};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    /// Lowercase; unique.
    pub username: String,
    pub password_hash: String,
    /// The three-word address of the user's page. Unique.
    pub slug: String,
    /// Secret token in the user's `/add/<token>` address. Unique; created on first use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_token: Option<String>,
    pub created_at: DateTime,
}

impl Store {
    /// False if the username, or the slug, is taken.
    pub async fn insert_user(&self, user: &User) -> Result<bool> {
        unless_duplicate(self.users.insert_one(user).await)
    }

    pub async fn user_by_id(&self, id: ObjectId) -> Result<Option<User>> {
        self.users.find_one(doc! { "_id": id }).await
    }

    pub async fn user_by_username(&self, username: &str) -> Result<Option<User>> {
        self.users.find_one(doc! { "username": username }).await
    }

    pub async fn user_by_slug(&self, slug: &str) -> Result<Option<User>> {
        self.users.find_one(doc! { "slug": slug }).await
    }

    pub async fn user_by_add_token(&self, token: &str) -> Result<Option<User>> {
        self.users.find_one(doc! { "addToken": token }).await
    }

    /// Sets the user's add token to `token` if they don't have one yet.
    /// Returns the one they have now.
    pub async fn ensure_add_token(&self, id: ObjectId, token: &str) -> Result<Option<String>> {
        let updated = self.set_add_token(doc! { "_id": id, "addToken": { "$exists": false } }, token).await?;
        match updated {
            Some(user) => Ok(user.add_token),
            // Another request has just created one.
            None => Ok(self.user_by_id(id).await?.and_then(|user| user.add_token)),
        }
    }

    pub async fn replace_add_token(&self, id: ObjectId, token: &str) -> Result<Option<String>> {
        Ok(self.set_add_token(doc! { "_id": id }, token).await?.and_then(|user| user.add_token))
    }

    async fn set_add_token(&self, filter: Document, token: &str) -> Result<Option<User>> {
        self.users
            .find_one_and_update(filter, doc! { "$set": { "addToken": token } })
            .return_document(ReturnDocument::After)
            .await
    }
}
