//! What a page says about itself, as gathered by `collect.js`.

use serde::Deserialize;
use serde_json::Value;

pub const COLLECT: &str = include_str!("collect.js");

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PageData {
    pub title: Option<String>,
    pub og_title: Option<String>,
    pub description: Option<String>,
    pub og_description: Option<String>,
    pub author: Option<String>,
    pub published: Option<String>,
    pub modified: Option<String>,
    /// The page's schema.org descriptions.
    pub json_ld: Vec<Value>,
    pub body_start: String,
    pub has_challenge: bool,
}

/// Seen in the title or text of bot checks (Cloudflare and the like).
const CHALLENGE_MARKERS: [&str; 5] = [
    "just a moment",
    "attention required",
    "checking your browser",
    "verify you are human",
    "please verify you are a human",
];

impl PageData {
    /// The title made for sharing, or else the page's own.
    pub fn title(&self) -> &str {
        self.og_title.as_deref().or(self.title.as_deref()).unwrap_or_default().trim()
    }

    pub fn description(&self) -> &str {
        self.og_description.as_deref().or(self.description.as_deref()).unwrap_or_default().trim()
    }

    /// Whether this is a "are you human?" page instead of the real one.
    pub fn is_bot_check(&self) -> bool {
        let title = self.title.as_deref().unwrap_or_default().to_lowercase();
        let body = self.body_start.to_lowercase();
        self.has_challenge || CHALLENGE_MARKERS.iter().any(|marker| title.contains(marker) || body.contains(marker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(json: &str) -> PageData {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn prefers_the_sharing_title() {
        let both = page(r#"{"title":"Page · Site","ogTitle":" Page ","description":"d","ogDescription":null}"#);
        assert_eq!((both.title(), both.description()), ("Page", "d"));
        assert_eq!(page(r#"{"title":null}"#).title(), "");
    }

    #[test]
    fn recognizes_bot_checks() {
        assert!(page(r#"{"title":"Just a moment..."}"#).is_bot_check());
        assert!(page(r#"{"bodyStart":"Please VERIFY you are human"}"#).is_bot_check());
        assert!(page(r#"{"hasChallenge":true}"#).is_bot_check());
        assert!(!page(r#"{"title":"Moments","bodyStart":"Hello"}"#).is_bot_check());
    }
}
