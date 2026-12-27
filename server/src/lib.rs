//! The serendipity server. See ARCHITECTURE.md for a guided tour.
//!
//! Dependencies point one way: `http` → `accounts` / `links` → `store` and
//! `util`. `preview` is optional: everything else only knows its
//! [`preview::Previewer`] trait.

pub mod accounts;
pub mod config;
pub mod error;
pub mod http;
pub mod links;
pub mod preview;
pub mod store;
pub mod util;
