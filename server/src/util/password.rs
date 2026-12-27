//! Password hashing with scrypt.
//!
//! Stored as `scrypt$N$r$p$salt$hash` (base64url), so the parameters can
//! change later without breaking existing accounts.

use std::sync::Arc;

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use scrypt::{Params, scrypt};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

const LOG_N: u8 = 15;
const R: u32 = 8;
const P: u32 = 1;
const KEY_LENGTH: usize = 32;

fn hash(password: &str) -> String {
    let salt: [u8; 16] = rand::random();
    let mut key = [0u8; KEY_LENGTH];
    let params = Params::new(LOG_N, R, P).expect("valid scrypt parameters");
    scrypt(password.as_bytes(), &salt, &params, &mut key).expect("valid key length");
    format!("scrypt${}${R}${P}${}${}", 1u64 << LOG_N, BASE64.encode(salt), BASE64.encode(key))
}

/// False for a wrong password, and for a stored value that isn't a valid hash.
fn verify(password: &str, stored: &str) -> bool {
    try_verify(password, stored).unwrap_or(false)
}

fn try_verify(password: &str, stored: &str) -> Option<bool> {
    let mut parts = stored.split('$');
    if parts.next()? != "scrypt" {
        return None;
    }
    let n: u64 = parts.next()?.parse().ok()?;
    let r = parts.next()?.parse().ok()?;
    let p = parts.next()?.parse().ok()?;
    let salt = BASE64.decode(parts.next()?).ok()?;
    let expected = BASE64.decode(parts.next()?).ok()?;
    if !n.is_power_of_two() {
        return None;
    }
    let params = Params::new(n.ilog2() as u8, r, p).ok()?;
    let mut actual = vec![0u8; expected.len()];
    scrypt(password.as_bytes(), &salt, &params, &mut actual).ok()?;
    Some(actual.ct_eq(&expected).into())
}

/// Hashes passwords away from the async threads.
///
/// A hash takes tens of milliseconds of pure CPU and 32 MB. Run directly in a
/// request it would stall every other request on that thread, so it goes to
/// tokio's blocking pool, at most one per CPU core at a time.
pub struct PasswordHasher {
    slots: Arc<Semaphore>,
    /// Checked when the user doesn't exist, so a login takes the same time
    /// either way and doesn't reveal which usernames are taken.
    decoy: String,
}

impl PasswordHasher {
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self { slots: Arc::new(Semaphore::new(cores)), decoy: hash(&super::token::generate::<16>()) }
    }

    pub async fn hash(&self, password: String) -> anyhow::Result<String> {
        self.run(move || hash(&password)).await
    }

    /// Checks `password` against `stored`, or takes as long and returns false
    /// if there's nothing stored.
    pub async fn verify(&self, password: String, stored: Option<String>) -> anyhow::Result<bool> {
        let exists = stored.is_some();
        let stored = stored.unwrap_or_else(|| self.decoy.clone());
        Ok(self.run(move || verify(&password, &stored)).await? && exists)
    }

    async fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
        let slot = self.slots.clone().acquire_owned().await?;
        let work = move || {
            // Held by the work, not the request: if the browser disconnects,
            // the work still runs to its end, and has to count until then.
            let _slot = slot;
            work()
        };
        Ok(tokio::task::spawn_blocking(work).await?)
    }
}

impl Default for PasswordHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_only_the_right_password() {
        let stored = hash("correct horse");
        assert!(stored.starts_with("scrypt$32768$8$1$"));
        assert!(verify("correct horse", &stored));
        assert!(!verify("wrong horse", &stored));
        assert_ne!(stored, hash("correct horse"), "salted");
    }

    #[test]
    fn verifies_hashes_from_the_node_server() {
        // Made with Node's crypto.scrypt, as the first version of the server did.
        let stored = "scrypt$32768$8$1$MDEyMzQ1Njc4OWFiY2RlZg$Xsc93AT2PVwp8DVRbDuuz2d9OzZxT17KmvM4t9w0Sm0";
        assert!(verify("pässword", stored));
        assert!(!verify("password", stored));
    }

    #[test]
    fn malformed_hashes_never_match() {
        for bad in
            ["", "scrypt", "bcrypt$1$2$3$aa$bb", "scrypt$3$8$1$aa$aa", "scrypt$32768$8$1$aa$", "scrypt$0$8$1$aa$aa"]
        {
            assert!(!verify("", bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn abandoned_work_keeps_its_slot() {
        let hasher = PasswordHasher::new();
        let all = hasher.slots.available_permits();
        let (started, has_started) = tokio::sync::oneshot::channel();
        let (finish, may_finish) = std::sync::mpsc::channel::<()>();
        let request = hasher.run(move || {
            started.send(()).unwrap();
            _ = may_finish.recv();
        });
        tokio::select! {
            _ = request => panic!("can't be done yet"),
            _ = has_started => {} // Drops the request.
        }
        assert_eq!(hasher.slots.available_permits(), all - 1);
        finish.send(()).unwrap();
        _ = hasher.slots.acquire_many(all as u32).await.unwrap();
    }

    #[tokio::test]
    async fn unknown_users_never_verify() {
        let hasher = PasswordHasher::new();
        assert!(!hasher.verify("anything".into(), None).await.unwrap());
    }
}
