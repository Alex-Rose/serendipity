//! Follows a page's "lifecycle" events to know when it's ready for its picture.

use std::time::Duration;

/// After a page has loaded, how long to wait for it to settle (lazy images,
/// late scripts). Many sites (ads, analytics) never go fully quiet.
pub const SETTLE: Duration = Duration::from_secs(5);

/// Each document a page loads has its own loader id. A script that sends the
/// visitor elsewhere starts a new document, with events of its own.
#[derive(Debug)]
pub struct LoadTracker {
    /// The empty page that was there before. Its events don't count.
    blank: String,
    current: Option<String>,
    loaded: bool,
    quiet: bool,
}

impl LoadTracker {
    pub fn new(blank: String) -> Self {
        Self { blank, current: None, loaded: false, quiet: false }
    }

    pub fn observe(&mut self, loader: &str, event: &str) {
        if loader == self.blank {
            return;
        }
        if self.current.as_deref() != Some(loader) {
            self.current = Some(loader.to_owned());
            self.loaded = false;
            self.quiet = false;
        }
        match event {
            "load" => self.loaded = true,
            // No requests for half a second.
            "networkIdle" => self.quiet = true,
            _ => {}
        }
    }

    /// Whether this is the document on screen, rather than one that was asked for.
    pub fn is_showing(&self, loader: &str) -> bool {
        self.current.as_deref() == Some(loader)
    }

    /// The page and everything it refers to has loaded.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Loaded, and done making requests.
    pub fn is_settled(&self) -> bool {
        self.loaded && self.quiet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(events: &[(&str, &str)]) -> LoadTracker {
        let mut tracker = LoadTracker::new("blank".into());
        for (loader, event) in events {
            tracker.observe(loader, event);
        }
        tracker
    }

    #[test]
    fn waits_for_load_then_quiet() {
        assert!(!after(&[]).is_showing("a"));
        assert!(after(&[("a", "init")]).is_showing("a"));
        assert!(!after(&[("a", "init"), ("a", "DOMContentLoaded")]).is_loaded());
        let loaded = after(&[("a", "init"), ("a", "load")]);
        assert!(loaded.is_loaded() && !loaded.is_settled());
        assert!(after(&[("a", "load"), ("a", "networkIdle")]).is_settled());
    }

    #[test]
    fn ignores_the_blank_page() {
        let tracker = after(&[("blank", "load"), ("blank", "networkIdle")]);
        assert!(!tracker.is_loaded() && !tracker.is_showing("blank"));
    }

    #[test]
    fn starts_over_when_a_script_redirects() {
        let tracker = after(&[("a", "load"), ("a", "networkIdle"), ("b", "init")]);
        assert!(!tracker.is_loaded());
        assert!(after(&[("a", "load"), ("b", "init"), ("b", "load"), ("b", "networkIdle")]).is_settled());
    }
}
