//! What can go wrong, in the application's terms. `http` decides how each
//! kind looks to a browser.

use std::{borrow::Cow, time::Duration};

/// Text fit to show people.
type Message = Cow<'static, str>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input doesn't make sense.
    #[error("{0}")]
    Invalid(Message),
    #[error("Please log in.")]
    LoginRequired,
    #[error("Wrong username or password.")]
    WrongCredentials,
    #[error("{0}")]
    NotFound(Message),
    /// It clashes with something that's already there.
    #[error("{0}")]
    Conflict(Message),
    #[error("{message}")]
    LimitReached { message: Message, retry_after: Option<Duration> },
    /// Our fault: logged, never shown.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<mongodb::error::Error> for Error {
    fn from(error: mongodb::error::Error) -> Self {
        Self::Internal(error.into())
    }
}
