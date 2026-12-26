//! Limits on adding links.
//!
//! They're generous, so nobody adding links by hand will reach them, but a
//! leaked add address (or a script) can't fill up the database. They're
//! counted from the links themselves, so they hold across restarts and
//! instances.
//!
//! Counting and then saving would let simultaneous requests all pass the
//! count. So each add first inserts a reservation, then counts the saved links
//! plus the reservations ahead of its own. A link that's saved but whose
//! reservation isn't removed yet is counted twice, which can only refuse an
//! add, never let one through.

use std::time::Duration;

use bson::oid::ObjectId;
use mongodb::bson;

use super::LinkService;
use crate::error::{Error, Result};

const TOTAL: u64 = 10_000;
const PER_HOUR: u64 = 100;
const PER_DAY: u64 = 300;
/// Adds one person can have going at once.
const AT_ONCE: u64 = 5;

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How much of each limit is used up, reservations ahead included.
#[derive(Debug, Default, Clone, Copy)]
struct Usage {
    at_once: u64,
    total: u64,
    last_hour: u64,
    last_day: u64,
}

/// Why one more link can't be added, or None if it can.
fn refusal(usage: Usage) -> Option<&'static str> {
    if usage.at_once >= AT_ONCE {
        Some("You're already saving several links. Wait for them to finish, then try again.")
    } else if usage.total >= TOTAL {
        Some("Your page has reached its limit of 10,000 links. Remove some to add more.")
    } else if usage.last_hour >= PER_HOUR {
        Some("You've added 100 links in the last hour. Please try again a bit later.")
    } else if usage.last_day >= PER_DAY {
        Some("You've added 300 links in the last day. Please try again later.")
    } else {
        None
    }
}

impl LinkService {
    /// Runs `add`, which saves at most one link, if it fits in the user's limits.
    ///
    /// The caller must see this through to the end (see `http::detached`), or
    /// the reservation stays behind until it expires.
    pub(super) async fn with_reservation<T>(
        &self,
        user_id: ObjectId,
        add: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let reservation = self.store.insert_reservation(user_id).await?;
        let result = async {
            let ahead = self.store.reservations_ahead_of(&reservation).await?;
            match refusal(self.usage(user_id, ahead).await?) {
                Some(message) => Err(Error::LimitReached { message: message.into(), retry_after: None }),
                None => add.await,
            }
        }
        .await;
        if let Err(error) = self.store.delete_reservation(reservation.id).await {
            // It expires by itself; whether the link was saved matters more.
            tracing::warn!("Couldn't remove a reservation: {error}");
        }
        result
    }

    async fn usage(&self, user_id: ObjectId, ahead: u64) -> Result<Usage> {
        let (total, last_hour, last_day) = tokio::try_join!(
            self.store.count_links(user_id, None, TOTAL),
            self.store.count_links(user_id, Some(HOUR), PER_HOUR),
            self.store.count_links(user_id, Some(DAY), PER_DAY),
        )?;
        Ok(Usage { at_once: ahead, total: total + ahead, last_hour: last_hour + ahead, last_day: last_day + ahead })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_only_at_a_limit() {
        let just_under = Usage { at_once: 4, total: 9_999, last_hour: 99, last_day: 299 };
        assert_eq!(refusal(Usage::default()), None);
        assert_eq!(refusal(just_under), None);
        assert!(refusal(Usage { at_once: 5, ..just_under }).unwrap().contains("already saving"));
        assert!(refusal(Usage { total: 10_000, ..just_under }).unwrap().contains("10,000"));
        assert!(refusal(Usage { last_hour: 100, ..just_under }).unwrap().contains("hour"));
        assert!(refusal(Usage { last_day: 300, ..just_under }).unwrap().contains("day"));
    }
}
