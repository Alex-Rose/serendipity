//! Works out what a page is about from its schema.org data (JSON-LD).

use serde_json::{Map, Value};

/// schema.org types and our name for them. The first one found on the page
/// wins, so specific types come before general ones.
const CATEGORIES: [(&str, &str); 15] = [
    ("Recipe", "recipe"),
    ("Movie", "movie"),
    ("TVSeries", "tv-series"),
    ("TVEpisode", "tv-episode"),
    ("VideoObject", "video"),
    ("MusicRecording", "music"),
    ("Book", "book"),
    ("Product", "product"),
    ("Event", "event"),
    ("NewsArticle", "news-article"),
    ("BlogPosting", "blog-post"),
    ("Article", "article"),
    ("Person", "person"),
    ("Organization", "organization"),
    ("WebPage", "webpage"),
];

type Node = Map<String, Value>;

/// The page's category, and the schema.org description it's based on, if any.
pub fn classify(json_ld: &[Value]) -> (&'static str, Option<&Node>) {
    let mut nodes = Vec::new();
    flatten(json_ld, &mut nodes);
    CATEGORIES
        .iter()
        .find_map(|(kind, category)| {
            let node = nodes.iter().find(|node| has_type(node, kind))?;
            Some((*category, Some(*node)))
        })
        .unwrap_or(("webpage", None))
}

/// Descriptions can be nested in lists and in each other's "@graph".
fn flatten<'a>(values: &'a [Value], nodes: &mut Vec<&'a Node>) {
    for value in values {
        match value {
            Value::Array(values) => flatten(values, nodes),
            Value::Object(node) => {
                nodes.push(node);
                if let Some(Value::Array(graph)) = node.get("@graph") {
                    flatten(graph, nodes);
                }
            }
            _ => {}
        }
    }
}

fn has_type(node: &Node, kind: &str) -> bool {
    match node.get("@type") {
        Some(Value::String(own)) => own == kind,
        Some(Value::Array(own)) => own.iter().any(|own| own == kind),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn category(json_ld: Value) -> &'static str {
        classify(&[json_ld]).0
    }

    #[test]
    fn finds_the_most_specific_type() {
        assert_eq!(category(json!({ "@type": "Movie" })), "movie");
        assert_eq!(category(json!([{ "@type": "WebPage" }, { "@type": ["Thing", "Recipe"] }])), "recipe");
        assert_eq!(category(json!({ "@graph": [{ "@type": "Organization" }, { "@type": "Article" }] })), "article");
    }

    #[test]
    fn anything_else_is_a_webpage() {
        for other in [json!(null), json!("Movie"), json!({}), json!({ "@type": 5 }), json!({ "@type": "Spaceship" })] {
            assert_eq!(category(other), "webpage");
        }
        assert!(classify(&[]).1.is_none());
    }
}
