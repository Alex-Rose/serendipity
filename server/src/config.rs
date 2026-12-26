//! All settings come from environment variables; see README.md.

use std::{path::PathBuf, str::FromStr};

use anyhow::{Context, bail};

use crate::util::client_address::TrustProxy;

/// Whether the session cookie is HTTPS-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieSecure {
    /// When the request came over HTTPS (behind a proxy, that needs `TRUST_PROXY`).
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub mongodb_uri: String,
    /// The built pages (`npm run build`).
    pub site_dir: PathBuf,
    pub trust_proxy: TrustProxy,
    pub cookie_secure: CookieSecure,
    /// Let links and captures reach loopback and private network addresses.
    pub allow_private_urls: bool,
    /// None when link previews are turned off.
    pub preview: Option<PreviewConfig>,
}

#[derive(Debug, Clone)]
pub struct PreviewConfig {
    /// How many pages may be captured at once.
    pub concurrency: usize,
    /// The Chromium to run; found automatically if not set.
    pub chromium: Option<PathBuf>,
    /// Run Chromium with its sandbox. Most containers can't.
    pub sandbox: bool,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        // Compose files pass unset settings on as empty strings.
        let var = |name: &str| lookup(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());

        let cookie_secure = match var("COOKIE_SECURE") {
            None => CookieSecure::Auto,
            Some(value) if value.eq_ignore_ascii_case("auto") => CookieSecure::Auto,
            Some(value) if flag("COOKIE_SECURE", &value)? => CookieSecure::Always,
            Some(_) => CookieSecure::Never,
        };
        let flag_or = |name: &str, default| var(name).map_or(Ok(default), |value| flag(name, &value));

        let preview = PreviewConfig {
            concurrency: parse_or(var, "SERENDIPITY_CAPTURE_CONCURRENCY", 2)?,
            chromium: var("SERENDIPITY_CHROMIUM").map(PathBuf::from),
            sandbox: flag_or("SERENDIPITY_CHROMIUM_SANDBOX", true)?,
        };
        if preview.concurrency == 0 {
            bail!(
                "SERENDIPITY_CAPTURE_CONCURRENCY must be at least 1 (to turn previews off, set SERENDIPITY_CAPTURE=off)"
            );
        }

        Ok(Self {
            port: parse_or(var, "PORT", 3000)?,
            mongodb_uri: var("MONGODB_URI").unwrap_or_else(|| "mongodb://localhost:27017/serendipity".into()),
            site_dir: var("SERENDIPITY_SITE_DIR").unwrap_or_else(|| "dist".into()).into(),
            trust_proxy: TrustProxy::parse(&var("TRUST_PROXY").unwrap_or_default()).context("TRUST_PROXY")?,
            cookie_secure,
            allow_private_urls: flag_or("SERENDIPITY_ALLOW_PRIVATE_URLS", false)?,
            preview: flag_or("SERENDIPITY_CAPTURE", true)?.then_some(preview),
        })
    }
}

fn flag(name: &str, value: &str) -> anyhow::Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => bail!("{name} should be \"on\" or \"off\", not \"{value}\""),
    }
}

fn parse_or<T: FromStr>(var: impl Fn(&str) -> Option<String>, name: &str, default: T) -> anyhow::Result<T> {
    match var(name) {
        None => Ok(default),
        Some(value) => value.parse().ok().with_context(|| format!("{name} can't be \"{value}\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(vars: &[(&str, &str)]) -> anyhow::Result<Config> {
        Config::from_lookup(|name| vars.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string()))
    }

    #[test]
    fn has_defaults() {
        let config = config(&[("COOKIE_SECURE", ""), ("TRUST_PROXY", "")]).unwrap();
        assert_eq!(config.port, 3000);
        assert_eq!(config.cookie_secure, CookieSecure::Auto);
        assert_eq!(config.trust_proxy, TrustProxy::None);
        assert!(!config.allow_private_urls);
        assert_eq!(config.preview.unwrap().concurrency, 2);
    }

    #[test]
    fn previews_can_be_turned_off() {
        assert!(config(&[("SERENDIPITY_CAPTURE", "off")]).unwrap().preview.is_none());
    }

    #[test]
    fn refuses_settings_it_doesnt_understand() {
        for bad in [
            ("PORT", "http"),
            ("SERENDIPITY_CAPTURE", "maybe"),
            ("SERENDIPITY_CAPTURE_CONCURRENCY", "0"),
            ("TRUST_PROXY", "x"),
        ] {
            assert!(config(&[bad]).is_err(), "{bad:?}");
        }
    }
}
