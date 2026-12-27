//! Makes the capture browser look like an ordinary desktop Chrome, as the
//! Node.js server's did, so fewer sites show it a bot check instead of the page.
//!
//! These are the evasions of puppeteer-extra-plugin-stealth (MIT, see LICENSE),
//! which the Node.js server used through playwright-extra:
//!
//! - the scripts in `evasions.json`, taken from the plugin by `regenerate.cjs`
//!   and added to each page exactly as the plugin added them;
//! - [`user_agent_override`], a port of its user-agent-override evasion;
//! - its defaultArgs and navigator.webdriver launch options, in `browser.rs`.
//!
//! chromiumoxide has a "stealth mode" too, but its own, simpler scripts break
//! pages (WebGL, and the page's own global variables).

use std::sync::LazyLock;

use chromiumoxide::cdp::browser_protocol::{
    emulation::{UserAgentBrandVersion, UserAgentMetadata},
    network::SetUserAgentOverrideParams,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Evasions {
    /// The function that sets up the plugin's helpers, then runs an evasion.
    wrapper: String,
    /// The plugin's helpers, as source code.
    utils: Value,
    evasions: Vec<Evasion>,
}

#[derive(Deserialize)]
struct Evasion {
    /// A script that doesn't need the helpers.
    script: Option<String>,
    /// Or a function that does, and what it's called with.
    main: Option<String>,
    #[serde(default)]
    args: Vec<Value>,
}

/// The scripts to run in every page and frame, before the page's own, in order.
pub static SCRIPTS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let file: Evasions = serde_json::from_str(include_str!("evasions.json")).expect("valid evasions.json");
    file.evasions
        .into_iter()
        .map(|evasion| match (evasion.script, evasion.main) {
            (Some(script), _) => script,
            // How the plugin's withUtils hands an evasion to the browser.
            (None, Some(main)) => {
                let arg = json!({ "_utilsFns": file.utils, "_mainFunction": main, "_args": evasion.args });
                format!("({})({arg});", file.wrapper)
            }
            (None, None) => panic!("evasions.json: an evasion with neither script nor main"),
        })
        .collect()
});

/// What the page's requests and `navigator` say about the browser, made from
/// Chromium's own user agent: a desktop Chrome, which on Linux claims to be on
/// Windows (most visitors are), with matching client hints and languages.
pub fn user_agent_override(browser_user_agent: &str) -> SetUserAgentOverrideParams {
    let mut ua = browser_user_agent.replace("HeadlessChrome/", "Chrome/");
    // Android's user agents say Linux too.
    if ua.contains("Linux")
        && !ua.contains("Android")
        && let Some(start) = ua.find('(')
        && let Some(length) = ua[start..].find(')')
    {
        ua.replace_range(start..=start + length, "(Windows NT 10.0; Win64; x64)");
    }
    let major = after(&ua, "Chrome/").map_or("", |version| take_while(version, |c| c.is_ascii_digit()));
    let mobile = ua.contains("Android");
    let (platform, platform_name) = if ua.contains("Mac OS X") {
        ("MacIntel", "Mac OS X")
    } else if mobile {
        ("Android", "Android")
    } else if ua.contains("Linux") {
        ("Linux", "Linux")
    } else {
        ("Win32", "Windows")
    };

    let metadata = UserAgentMetadata {
        brands: Some(brands(major)),
        full_version_list: None,
        platform: platform_name.into(),
        platform_version: platform_version(&ua).into(),
        architecture: if mobile { "" } else { "x86" }.into(),
        model: if mobile { android_model(&ua) } else { "" }.into(),
        mobile,
        bitness: None,
        wow64: None,
        form_factors: None,
    };
    let mut params = SetUserAgentOverrideParams::new(ua.clone());
    params.accept_language = Some("en-US,en".into());
    params.platform = Some(platform.into());
    params.user_agent_metadata = Some(metadata);
    params
}

/// Chrome's brands, with the made-up "Not A Brand" it adds so that sites don't
/// rely on the list. Its spelling and the order depend on the major version.
fn brands(major: &str) -> Vec<UserAgentBrandVersion> {
    const ORDERS: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    const ESCAPED: [char; 3] = [' ', ' ', ';'];
    // Chrome's user agent always has a version; just in case, any order will do.
    let order = ORDERS[major.parse::<usize>().map_or(0, |major| major % 6)];
    let grease = format!("{}Not{}A{}Brand", ESCAPED[order[0]], ESCAPED[order[1]], ESCAPED[order[2]]);
    let mut brands = vec![UserAgentBrandVersion::new("", ""); 3];
    brands[order[0]] = UserAgentBrandVersion::new(grease, "99");
    brands[order[1]] = UserAgentBrandVersion::new("Chromium", major);
    brands[order[2]] = UserAgentBrandVersion::new("Google Chrome", major);
    brands
}

/// The version of the operating system the user agent names, e.g. "10.0".
fn platform_version(ua: &str) -> &str {
    if let Some(rest) = after(ua, "Mac OS X ") {
        take_while(rest, |c| c != ')')
    } else if let Some(rest) = after(ua, "Android ") {
        take_while(rest, |c| c != ';')
    } else if let Some(rest) = after(ua, "Windows ") {
        let rest = rest.trim_start_matches(|c: char| !is_version_char(c));
        take_while(rest, is_version_char)
    } else {
        ""
    }
}

/// In "Android 14; Pixel 8)", "Pixel 8".
fn android_model(ua: &str) -> &str {
    after(ua, "Android")
        .and_then(|rest| rest.split_once("; ").map(|(_, model)| model))
        .map_or("", |model| take_while(model, |c| c != ')'))
}

/// The plugin's pattern for versions, `[\d|.]`, includes the `|`.
fn is_version_char(c: char) -> bool {
    c.is_ascii_digit() || c == '.' || c == '|'
}

fn after<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    text.find(start).map(|at| &text[at + start.len()..])
}

fn take_while(text: &str, keep: impl Fn(char) -> bool) -> &str {
    text.find(|c| !keep(c)).map_or(text, |end| &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/159.0.8154.6 Safari/537.36";

    #[test]
    fn makes_every_script() {
        assert_eq!(SCRIPTS.len(), 13);
        assert!(SCRIPTS.iter().all(|script| script.starts_with('(') && script.ends_with(");")));
    }

    #[test]
    fn claims_to_be_chrome_on_windows() {
        let params = user_agent_override(LINUX);
        assert_eq!(
            params.user_agent,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.6 Safari/537.36"
        );
        assert_eq!(params.platform.as_deref(), Some("Win32"));
        assert_eq!(params.accept_language.as_deref(), Some("en-US,en"));
        let metadata = params.user_agent_metadata.unwrap();
        assert_eq!((metadata.platform.as_str(), metadata.platform_version.as_str()), ("Windows", "10.0"));
        assert_eq!((metadata.architecture.as_str(), metadata.model.as_str(), metadata.mobile), ("x86", "", false));
    }

    #[test]
    fn brands_follow_the_version() {
        let names = |major| brands(major).into_iter().map(|brand| (brand.brand, brand.version)).collect::<Vec<_>>();
        // 159 % 6 == 3: the order [1, 2, 0].
        assert_eq!(
            names("159"),
            [("Google Chrome", "159"), (" Not;A Brand", "99"), ("Chromium", "159")].map(|(b, v)| (b.into(), v.into()))
        );
        assert_eq!(names("120")[0].0, " Not A;Brand");
    }

    #[test]
    fn keeps_a_mac_a_mac() {
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/159.0.0.0 Safari/537.36";
        let params = user_agent_override(mac);
        assert!(params.user_agent.contains("(Macintosh; Intel Mac OS X 10_15_7)"));
        assert_eq!(params.platform.as_deref(), Some("MacIntel"));
        assert_eq!(params.user_agent_metadata.unwrap().platform_version, "10_15_7");
    }
}
