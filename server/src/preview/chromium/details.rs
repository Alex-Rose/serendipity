//! A link's `metadata`: who made it and when.
//!
//! Details for specific categories (a movie's director, say) belong here too.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::page_data::PageData;
use crate::util::text::clip;

const AUTHOR_MAX: usize = 200;

/// `node` is the schema.org description the page's category came from.
pub fn details(page: &PageData, node: Option<&Map<String, Value>>) -> BTreeMap<String, String> {
    let field = |name: &str| node.and_then(|node| node.get(name));
    let date = |name: &str, fallback: &Option<String>| {
        let date = field(name).and_then(Value::as_str).or(fallback.as_deref())?;
        // Just the day of "2026-09-27T13:04:14Z".
        Some(clip(date, 10)).filter(|day| !day.is_empty())
    };
    let author = field("author").and_then(name_of).or(page.author.as_deref()).map(|author| clip(author, AUTHOR_MAX));
    let published = date("datePublished", &page.published);
    let updated = date("dateModified", &page.modified).filter(|updated| Some(updated) != published.as_ref());

    [("author", author.filter(|author| !author.is_empty())), ("published", published), ("updated", updated)]
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect()
}

/// An author is a name, a person or organization with a name, or a list of those.
fn name_of(author: &Value) -> Option<&str> {
    match author {
        Value::String(name) => Some(name),
        Value::Array(authors) => name_of(authors.first()?),
        Value::Object(person) => person.get("name")?.as_str(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn of(node: Value) -> Value {
        let page = PageData {
            author: Some("Meta Author".into()),
            published: Some("2020-01-02T03:04:05Z".into()),
            ..Default::default()
        };
        json!(details(&page, node.as_object()))
    }

    #[test]
    fn prefers_schema_org() {
        let node = json!({ "author": [{ "name": " Ada " }, "Bob"], "datePublished": "2026-09-27T13:04:14Z", "dateModified": "2026-10-01" });
        assert_eq!(of(node), json!({ "author": "Ada", "published": "2026-09-27", "updated": "2026-10-01" }));
    }

    #[test]
    fn falls_back_to_meta_tags() {
        assert_eq!(of(json!(null)), json!({ "author": "Meta Author", "published": "2020-01-02" }));
        assert_eq!(of(json!({ "author": 5, "datePublished": {} })), of(json!(null)));
    }

    #[test]
    fn leaves_out_an_update_on_the_same_day() {
        assert_eq!(of(json!({ "dateModified": "2020-01-02T23:00:00Z" })).get("updated"), None);
        assert_eq!(json!(details(&PageData::default(), None)), json!({}));
    }
}
