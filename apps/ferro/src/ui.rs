//! Browser UI bridge, pure part: the state the sidebar renders and the
//! commands it sends back. No CEF here, so it is unit-tested everywhere.
//!
//! Core → UI: `UiState` as JSON, passed to `rb.render(...)` in the UI page
//! whenever it changes. UI → core: `UiCommand` JSON, sent over the channel in
//! `rb_engine_cef::UI_MESSAGE_PREFIX`.

use rb_core::TabState;
use serde::{Deserialize, Serialize};

/// Placeholder search provider for address-bar input that is not a URL.
/// Which provider ships (and whether the user picks it on first run) is an
/// open product decision.
const SEARCH_URL: &str = "https://duckduckgo.com/?q=";

#[derive(Debug, Serialize, PartialEq)]
pub struct UiState {
    pub active: Option<u64>,
    /// The active tab's URL, for the address field.
    pub url: String,
    pub can_back: bool,
    pub can_forward: bool,
    /// Requests blocked on the active tab's current page.
    pub blocked: u32,
    pub shields: bool,
    /// DevTools is open for the active tab.
    pub devtools: bool,
    pub tabs: Vec<UiTab>,
    pub memory: UiMemory,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiTab {
    pub id: u64,
    pub title: String,
    pub host: String,
    /// `active`, `hidden`, `frozen`, `sleeping` (discarded) or `unloaded`.
    pub state: &'static str,
    pub audible: bool,
    /// Edited form fields saved for a sleeping tab, restored when it is opened.
    pub saved_fields: usize,
    pub pinned: bool,
    /// The user asked for this tab never to be put to sleep.
    pub keep_awake: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiMemory {
    /// PSS of the whole browser process tree; `None` until first sampled.
    pub bytes: Option<u64>,
    pub system_bytes: Option<u64>,
    pub live: usize,
    pub frozen: usize,
    pub sleeping: usize,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UiCommand {
    /// The page has loaded and wants the full state.
    Ready,
    Activate {
        tab: u64,
    },
    Close {
        tab: u64,
    },
    NewTab,
    /// Text typed into the address field.
    Navigate {
        input: String,
    },
    Back,
    Forward,
    Reload,
    SleepOthers,
    DevTools,
    Pin {
        tab: u64,
        pinned: bool,
    },
    /// Open or close the command bar.
    Palette,
    /// The command bar's text changed.
    PaletteQuery {
        q: String,
    },
    /// The user chose entry `id` for query `q`.
    PaletteRun {
        id: String,
        q: String,
    },
    PaletteClose,
    /// The command bar's content height, to size its overlay.
    PaletteSize {
        height: i32,
    },
    KeepAwake {
        tab: u64,
        on: bool,
    },
}

pub fn parse_command(body: &str) -> Result<UiCommand, serde_json::Error> {
    serde_json::from_str(body)
}

pub fn state_name(state: TabState) -> &'static str {
    match state {
        TabState::Active => "active",
        TabState::Hidden => "hidden",
        TabState::Frozen => "frozen",
        TabState::Discarded => "sleeping",
        TabState::Unloaded => "unloaded",
    }
}

/// `https://www.example.com:8080/a?b` → `www.example.com`.
pub fn host_of(url: &str) -> String {
    if ["about:", "data:", "blob:", "javascript:"]
        .iter()
        .any(|p| url.starts_with(p))
    {
        return String::new();
    }
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.to_owned()
}

/// A URL shown as a title before the page has given one: no scheme, no
/// trailing slash. `https://a.b/c/` → `a.b/c`.
pub fn display_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.trim_end_matches('/').to_owned()
}

/// Turn address-field input into a URL: keep explicit URLs, add a scheme to
/// things that look like hosts, search for everything else.
pub fn to_url(input: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    Some(address(text).unwrap_or_else(|| search_url(text)))
}

/// The URL for typed text that is an address (a URL, or a host with an
/// optional path), or `None` for words to search for.
pub fn address(input: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if ["http://", "https://", "file://"]
        .iter()
        .any(|s| lower.starts_with(s))
        || lower == "about:blank"
    {
        return Some(text.to_owned());
    }
    let looks_like_host = !text.contains(char::is_whitespace) && {
        let host = host_of(text);
        host.contains('.') || host == "localhost"
    };
    if !looks_like_host {
        return None;
    }
    let host = host_of(text);
    let local = host == "localhost"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_private());
    let scheme = if local { "http://" } else { "https://" };
    Some(format!("{scheme}{text}"))
}

/// The search results URL for `text`.
pub fn search_url(text: &str) -> String {
    format!("{SEARCH_URL}{}", query_encode(text.trim()))
}

fn query_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(
            parse_command(r#"{"cmd":"activate","tab":3}"#).unwrap(),
            UiCommand::Activate { tab: 3 }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"new_tab"}"#).unwrap(),
            UiCommand::NewTab
        );
        assert_eq!(
            parse_command(r#"{"cmd":"navigate","input":"rust-lang.org"}"#).unwrap(),
            UiCommand::Navigate {
                input: "rust-lang.org".into()
            }
        );
        assert!(parse_command(r#"{"cmd":"activate"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"dev_tools"}"#).unwrap(),
            UiCommand::DevTools
        );
        assert_eq!(
            parse_command(r#"{"cmd":"pin","tab":4,"pinned":true}"#).unwrap(),
            UiCommand::Pin {
                tab: 4,
                pinned: true
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"keep_awake","tab":4,"on":false}"#).unwrap(),
            UiCommand::KeepAwake { tab: 4, on: false }
        );
        assert!(parse_command(r#"{"cmd":"pin","tab":4}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"palette_run","id":"tab:2","q":"ru"}"#).unwrap(),
            UiCommand::PaletteRun {
                id: "tab:2".into(),
                q: "ru".into()
            }
        );
        assert!(parse_command(r#"{"cmd":"rm_rf"}"#).is_err());
        assert!(parse_command("not json").is_err());
    }

    #[test]
    fn hosts() {
        assert_eq!(
            host_of("https://www.example.com:8080/a?b"),
            "www.example.com"
        );
        assert_eq!(host_of("http://user@127.0.0.1:8765/x"), "127.0.0.1");
        assert_eq!(host_of("example.com/path"), "example.com");
        assert_eq!(host_of("http://[::1]:80/"), "[::1]");
        assert_eq!(host_of("about:blank"), "");
    }

    #[test]
    fn display_urls() {
        assert_eq!(display_url("https://a.b/c/"), "a.b/c");
        assert_eq!(
            display_url("http://127.0.0.1:8765/images.html"),
            "127.0.0.1:8765/images.html"
        );
        assert_eq!(display_url("about:blank"), "about:blank");
    }

    #[test]
    fn address_input() {
        assert_eq!(to_url("  "), None);
        assert_eq!(to_url("https://a.b/c").as_deref(), Some("https://a.b/c"));
        assert_eq!(
            to_url("rust-lang.org/learn").as_deref(),
            Some("https://rust-lang.org/learn")
        );
        assert_eq!(
            to_url("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            to_url("127.0.0.1:8765/x").as_deref(),
            Some("http://127.0.0.1:8765/x")
        );
        assert_eq!(
            to_url("borrow checker & lifetimes").as_deref(),
            Some("https://duckduckgo.com/?q=borrow+checker+%26+lifetimes")
        );
        assert_eq!(
            to_url("javascript:alert(1)").as_deref(),
            Some("https://duckduckgo.com/?q=javascript%3Aalert%281%29")
        );
    }

    #[test]
    fn state_serializes_for_the_page() {
        let state = UiState {
            active: Some(1),
            url: "https://a.b/".into(),
            can_back: false,
            can_forward: false,
            blocked: 2,
            shields: true,
            devtools: false,
            tabs: vec![UiTab {
                id: 1,
                title: "</script><b>".into(),
                host: "a.b".into(),
                state: "active",
                audible: false,
                saved_fields: 0,
                pinned: false,
                keep_awake: false,
            }],
            memory: UiMemory {
                bytes: None,
                system_bytes: Some(8),
                live: 1,
                frozen: 0,
                sleeping: 0,
            },
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains(r#""state":"active""#));
        // Titles are page-controlled; the page renders them with textContent.
        assert!(json.contains(r#""title":"</script><b>""#));
    }
}
