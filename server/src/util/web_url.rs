//! Web addresses: validation, and the names and keys derived from them.

use url::Url;

/// Parses `value` if it's an absolute http(s) URL.
pub fn parse(value: &str) -> Option<Url> {
    let url = Url::parse(value.trim()).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https") && url.has_host();
    is_web.then_some(url)
}

/// `host[:port]`, leaving out the scheme's default port.
fn host_and_port(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Key used to spot the same page saved twice: ignores the scheme, a leading
/// "www.", the #fragment and a trailing slash, which rarely change the page.
///
/// Stored in the database, and the same as `urlKey` in `extractor/`: changing
/// it means migrating saved links.
pub fn key(url: &Url) -> String {
    let host = host_and_port(url);
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = url.path().trim_end_matches('/');
    match url.query() {
        Some(query) if !query.is_empty() => format!("{host}{path}?{query}"),
        _ => format!("{host}{path}"),
    }
}

/// Turns a URL into the readable part of a file name: "github-com-lovell-sharp".
pub fn file_slug(url: &Url) -> String {
    /// File names are limited to 255 bytes on most systems.
    const MAX: usize = 150;
    let source = format!("{}{}", url.host_str().unwrap_or_default(), url.path());
    let slug = source
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    slug.chars().take(MAX).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        parse(value).unwrap()
    }

    #[test]
    fn accepts_only_absolute_web_urls() {
        assert_eq!(url(" https://Example.com ").as_str(), "https://example.com/");
        for bad in ["", "example.com", "ftp://example.com/", "javascript:alert(1)", "file:///etc/passwd", "http://"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn key_ignores_what_rarely_changes_the_page() {
        let same = [
            "https://example.com/a",
            "http://www.example.com/a/",
            "https://EXAMPLE.com:443/a#part",
            "https://example.com/a?",
        ];
        for value in same {
            assert_eq!(key(&url(value)), "example.com/a", "{value}");
        }
    }

    #[test]
    fn key_keeps_what_does() {
        assert_eq!(key(&url("https://example.com/a?b=1")), "example.com/a?b=1");
        assert_eq!(key(&url("http://example.com:8080/")), "example.com:8080");
        assert_eq!(key(&url("https://example.com/A")), "example.com/A");
    }

    #[test]
    fn file_slug_is_a_plain_name() {
        assert_eq!(file_slug(&url("https://github.com/lovell/sharp/")), "github-com-lovell-sharp");
        assert_eq!(file_slug(&url("https://a.b/%2e%2e/..//x_y")), "a-b-x-y");
        assert_eq!(file_slug(&url(&format!("https://a.b/{}", "x".repeat(500)))).len(), 150);
    }
}
