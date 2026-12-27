//! Accounts: signing up, logging in, sessions, and add addresses.

use std::time::{Duration, SystemTime};

use anyhow::{Context, anyhow};
use bson::{DateTime, oid::ObjectId};
use mongodb::bson;

use crate::{
    error::{Error, Result},
    store::{Session, Store, User},
    util::{password::PasswordHasher, slug, token},
};

const PASSWORD_MIN: usize = 5;
const PASSWORD_MAX: usize = 200;
const SESSION_BYTES: usize = 32;
const ADD_TOKEN_BYTES: usize = 24;

pub const SESSION_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct AccountService {
    store: Store,
    passwords: PasswordHasher,
}

/// A freshly started session. Only the browser gets the token.
pub struct LoggedIn {
    pub user: User,
    pub session_token: String,
}

impl AccountService {
    pub fn new(store: Store) -> Self {
        Self { store, passwords: PasswordHasher::new() }
    }

    pub async fn register(&self, username: &str, password: String) -> Result<LoggedIn> {
        let username = normalize_username(username);
        check_username(&username)?;
        check_password(&password)?;

        let password_hash = self.passwords.hash(password).await?;
        // A new random slug on the (very unlikely) chance one is already taken.
        for _ in 0..5 {
            let user = User {
                id: ObjectId::new(),
                username: username.clone(),
                password_hash: password_hash.clone(),
                slug: slug::generate(),
                add_token: None,
                created_at: DateTime::now(),
            };
            if self.store.insert_user(&user).await? {
                return self.start_session(user).await;
            }
            if self.store.user_by_username(&username).await?.is_some() {
                return Err(Error::Conflict("That username is taken. Try another one.".into()));
            }
        }
        Err(anyhow!("couldn't find a free page address").into())
    }

    pub async fn login(&self, username: &str, password: String) -> Result<LoggedIn> {
        // Nobody has a longer one, so there's no point in hashing it.
        let possible = password.chars().count() <= PASSWORD_MAX;
        let password = if possible { password } else { String::new() };
        let user = match possible {
            true => self.store.user_by_username(&normalize_username(username)).await?,
            false => None,
        };
        // Always check something, so the time taken doesn't tell who exists.
        let stored = user.as_ref().map(|user| user.password_hash.clone());
        let correct = self.passwords.verify(password, stored).await?;
        match user {
            Some(user) if correct => self.start_session(user).await,
            _ => Err(Error::WrongCredentials),
        }
    }

    async fn start_session(&self, user: User) -> Result<LoggedIn> {
        let session_token = token::generate::<SESSION_BYTES>();
        let session = Session {
            id: token::digest(&session_token),
            user_id: user.id,
            expires_at: DateTime::from_system_time(SystemTime::now() + SESSION_LIFETIME),
        };
        self.store.insert_session(&session).await?;
        Ok(LoggedIn { user, session_token })
    }

    /// The user this session token belongs to, if it's still good.
    pub async fn by_session(&self, session_token: &str) -> Result<Option<User>> {
        match self.store.session(&token::digest(session_token)).await? {
            Some(session) => Ok(self.store.user_by_id(session.user_id).await?),
            None => Ok(None),
        }
    }

    pub async fn end_session(&self, session_token: &str) -> Result<()> {
        Ok(self.store.delete_session(&token::digest(session_token)).await?)
    }

    /// Whose page is at this three-word address.
    pub async fn by_slug(&self, slug: &str) -> Result<Option<User>> {
        if !slug::is_valid(slug) {
            return Ok(None);
        }
        Ok(self.store.user_by_slug(slug).await?)
    }

    // ---------- Add addresses ----------
    //
    // Each person can get a secret /add/<token> address for saving links
    // without logging in. It's separate from the page's address, so people who
    // can see a page can't add to it.

    pub async fn by_add_token(&self, add_token: &str) -> Result<Option<User>> {
        if !token::has_shape(add_token, ADD_TOKEN_BYTES) {
            return Ok(None);
        }
        Ok(self.store.user_by_add_token(add_token).await?)
    }

    /// The user's add token, created if they don't have one yet.
    pub async fn add_token(&self, user: &User) -> Result<String> {
        if let Some(token) = &user.add_token {
            return Ok(token.clone());
        }
        let token = self.store.ensure_add_token(user.id, &token::generate::<ADD_TOKEN_BYTES>()).await?;
        Ok(token.context("the user is gone")?)
    }

    /// Replaces the user's add token, so the old address stops working.
    pub async fn replace_add_token(&self, user: &User) -> Result<String> {
        let token = self.store.replace_add_token(user.id, &token::generate::<ADD_TOKEN_BYTES>()).await?;
        Ok(token.context("the user is gone")?)
    }
}

fn normalize_username(username: &str) -> String {
    username.trim().to_lowercase()
}

fn check_username(username: &str) -> Result<()> {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
    if (3..=32).contains(&username.len()) && username.bytes().all(allowed) {
        return Ok(());
    }
    Err(Error::Invalid("Pick a username of 3 to 32 letters, numbers, - or _.".into()))
}

fn check_password(password: &str) -> Result<()> {
    match password.chars().count() {
        ..PASSWORD_MIN => Err(Error::Invalid(format!("Use a password of at least {PASSWORD_MIN} characters.").into())),
        PASSWORD_MIN..=PASSWORD_MAX => Ok(()),
        _ => Err(Error::Invalid(format!("Use a password of at most {PASSWORD_MAX} characters.").into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        for good in ["abc", "a_b-9", &"x".repeat(32)] {
            assert!(check_username(good).is_ok(), "{good}");
        }
        for bad in ["", "ab", "Abc", "a b", "añb", "a.b", &"x".repeat(33)] {
            assert!(check_username(bad).is_err(), "{bad}");
        }
        assert_eq!(normalize_username(" Alice "), "alice");
    }

    #[test]
    fn passwords() {
        assert!(check_password("1234").is_err());
        assert!(check_password("ñññññ").is_ok(), "counts characters, not bytes");
        assert!(check_password(&"x".repeat(201)).is_err());
    }
}
