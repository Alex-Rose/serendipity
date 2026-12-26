use std::time::{Duration, SystemTime};

use bson::{DateTime, doc, oid::ObjectId};
use mongodb::bson;
use serde::{Deserialize, Serialize};

use super::{Result, Store};

/// Longer than any add takes, including a capture waiting for its turn.
const LIFETIME: Duration = Duration::from_secs(15 * 60);

/// A link being added right now, counted towards its owner's limits until
/// it's saved. Expires on its own if the server dies.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reservation {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub user_id: ObjectId,
    pub expires_at: DateTime,
}

impl Store {
    pub async fn insert_reservation(&self, user_id: ObjectId) -> Result<Reservation> {
        let expires_at = DateTime::from_system_time(SystemTime::now() + LIFETIME);
        let reservation = Reservation { id: ObjectId::new(), user_id, expires_at };
        self.reservations.insert_one(&reservation).await?;
        Ok(reservation)
    }

    /// How many of the same user's reservations come before this one.
    pub async fn reservations_ahead_of(&self, reservation: &Reservation) -> Result<u64> {
        let ahead = doc! {
            "userId": reservation.user_id,
            "_id": { "$lt": reservation.id },
            "expiresAt": { "$gt": DateTime::now() },
        };
        self.reservations.count_documents(ahead).await
    }

    pub async fn delete_reservation(&self, id: ObjectId) -> Result<()> {
        self.reservations.delete_one(doc! { "_id": id }).await?;
        Ok(())
    }
}
