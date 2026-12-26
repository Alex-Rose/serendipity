//! Work that must finish even if the browser goes away.
//!
//! When a client disconnects, its request's future is dropped, which stops it
//! at whatever `.await` it had reached. That's usually what you want, but not
//! halfway through several database writes.

use anyhow::Context;

use crate::error::Result;

/// Runs `work` as its own task, and waits for its result.
pub async fn detached<T: Send + 'static>(work: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
    tokio::spawn(work).await.context("a request's task failed")?
}
