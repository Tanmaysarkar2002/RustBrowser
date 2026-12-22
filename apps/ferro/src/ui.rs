//! Browser UI bridge, pure part: the state the sidebar renders and the
//! commands it sends back. No CEF here, so it is unit-tested everywhere.
//!
//! Core → UI: `UiState` as JSON, passed to `rb.render(...)` in the UI page
//! whenever it changes. UI → core: `UiCommand` JSON, sent over the channel in
//! `rb_engine_cef::UI_MESSAGE_PREFIX`.

use crate::settings::{SearchEngine, SleepAfter};
use rb_core::TabState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, PartialEq)]
pub struct UiState {
    /// A private window: the pages show it, and tint themselves.
    pub private: bool,
    pub active: Option<u64>,
    /// The active tab's URL, for the address field.
    pub url: String,
    pub can_back: bool,
    pub can_forward: bool,
    /// Requests blocked on the active tab's current page.
    pub blocked: u32,
    /// The active page came over HTTPS with a valid certificate.
    pub secure: bool,
    pub shields: bool,
    /// DevTools is open for the active tab.
    pub devtools: bool,
    /// The active page's zoom in percent; the toolbar shows it when not 100.
    pub zoom: u32,
    /// A closed tab can be reopened (Ctrl+Shift+T).
    pub can_reopen: bool,
    pub tabs: Vec<UiTab>,
    /// The groups of the current workspace.
    pub groups: Vec<UiGroup>,
    /// The workspace on screen, and all of them in order.
    pub workspace: u64,
    pub workspaces: Vec<UiWorkspace>,
    pub memory: UiMemory,
    /// This window's downloads of this run, oldest first (the sidebar).
    pub downloads: Vec<UiDownload>,
    /// The toolbar's downloads button.
    pub downloads_button: UiDownloadsButton,
    /// The downloads page is open.
    pub downloads_open: bool,
    /// A permission request from the active tab, waiting for an answer.
    pub prompt: Option<UiPrompt>,
    /// The window was asked to close while this many downloads still run:
    /// the toolbar asks whether to close anyway.
    pub close_warning: Option<usize>,
    /// The active page is bookmarked; `None` when it cannot be (not a web
    /// page): the star hides.
    pub bookmarked: Option<bool>,
}

/// What the Settings page renders.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiSettingsPage {
    /// A private window: clearing browsing data is the main window's job.
    pub private: bool,
    pub search_engine: SearchEngine,
    pub engines: Vec<UiChoice>,
    pub sleep_after: SleepAfter,
    pub sleep_choices: Vec<UiChoice>,
    pub ask_where: bool,
    /// History, bookmarks and page state are saved (encrypted) on this
    /// device; otherwise they last until Ferro closes.
    pub saved: bool,
    /// The ad-blocking switch.
    pub ad_blocking: bool,
    /// Where the ad-blocking filter lists stand.
    pub lists: crate::filter_lists::ListStatus,
    pub version: String,
    pub chromium: String,
}

/// One option of a setting: its value as the page sends it back, and its
/// label.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiChoice {
    pub id: String,
    pub name: &'static str,
}

impl UiChoice {
    /// The choices for `all`, with ids as serde writes the values.
    pub fn list<T: Serialize + Copy>(all: &[T], name: impl Fn(T) -> &'static str) -> Vec<UiChoice> {
        all.iter()
            .map(|&v| UiChoice {
                id: serde_json::to_value(v)
                    .ok()
                    .and_then(|j| j.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                name: name(v),
            })
            .collect()
    }
}

/// The address of a new tab: blank, with the new-tab page over it.
pub const NEW_TAB_URL: &str = "about:blank";

/// A tab at this address shows the new-tab page.
pub fn is_new_tab(url: &str) -> bool {
    url.is_empty() || url == NEW_TAB_URL
}

/// What the new-tab page renders.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiNewTabPage {
    /// A private window: no most-visited sites.
    pub private: bool,
    /// The search engine's name, for the search box.
    pub engine: &'static str,
    pub top: Vec<UiTile>,
    pub bookmarks: Vec<UiTile>,
}

/// A site or bookmark on the new-tab page.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiTile {
    pub url: String,
    pub title: String,
    pub host: String,
    /// For most-visited sites: what to forget to remove it.
    pub site: Option<String>,
}

/// What the library page renders.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiLibraryPage {
    /// A private window: no history to show (it records none).
    pub private: bool,
    pub view: LibraryView,
    /// History and bookmarks are saved (encrypted) across restarts.
    pub saved: bool,
    /// The search the lists answer, as the page sent it.
    pub q: String,
    /// Newest first; at most `LIBRARY_LIMIT`.
    pub history: Vec<UiPage>,
    /// Entries in the whole history.
    pub history_total: usize,
    pub bookmarks: Vec<UiBookmark>,
}

/// A history entry.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiPage {
    pub url: String,
    pub title: String,
    pub host: String,
    /// Seconds since the Unix epoch.
    pub time: u64,
    pub visits: u32,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiBookmark {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub host: String,
    /// Seconds since the Unix epoch.
    pub added: u64,
}

/// The most entries a library list sends; older ones are found by search.
pub const LIBRARY_LIMIT: usize = 300;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UiDownload {
    /// The download's id in the history.
    pub id: u64,
    pub name: String,
    /// The site it came from ("files.example"), empty if not a web address.
    pub site: String,
    /// Seconds since the Unix epoch.
    pub started: u64,
    pub received: i64,
    pub total: Option<i64>,
    /// "progress", "paused", "done", "cancelled", "failed", "interrupted"
    /// (Ferro stopped first) or "deleted" (done, but the file is gone).
    pub state: &'static str,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct UiDownloadsButton {
    /// Any download in this window's list or history: the button shows.
    pub any: bool,
    pub running: usize,
    /// Share done of the running downloads (0..1), if their sizes are known.
    pub progress: Option<f64>,
    /// A download finished since the page was last opened.
    pub unseen: bool,
}

/// What the downloads page renders.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiDownloadsPage {
    pub private: bool,
    /// Newest first.
    pub items: Vec<UiDownload>,
    /// The history is saved (encrypted) across restarts.
    pub saved: bool,
    pub ask_where: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiPrompt {
    pub id: u64,
    /// The requesting site, as Ferro names it (never page text).
    pub site: String,
    pub text: String,
    pub kinds: Vec<&'static str>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiGroup {
    pub id: u64,
    pub name: String,
    /// Index into the page's group colours (`GROUP_COLORS`).
    pub color: u8,
    pub collapsed: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiWorkspace {
    pub id: u64,
    pub name: String,
    pub tabs: usize,
    /// Index into the page's colours; `None` is the default accent.
    pub color: Option<u8>,
    /// A short symbol (usually an emoji); `None` shows the name's initial.
    pub icon: Option<String>,
}

/// How many group colours the UI pages define.
pub const GROUP_COLORS: u8 = 8;
/// Longest group or workspace name kept.
pub const MAX_NAME_CHARS: usize = 40;

/// Longest workspace icon kept, in bytes: room for one emoji sequence.
pub const MAX_ICON_BYTES: usize = 16;

/// A workspace icon from the page: one short symbol with no spaces or
/// markup characters. Anything else means "no icon".
pub fn clean_icon(icon: &str) -> Option<String> {
    let ok = !icon.is_empty()
        && icon.len() <= MAX_ICON_BYTES
        && icon.chars().count() <= 8
        && !icon
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "<>&\"'`\\".contains(c));
    ok.then(|| icon.to_owned())
}

/// A user-typed name: one line, trimmed, at most `MAX_NAME_CHARS`.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim_end()
        .to_owned()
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
    pub group: Option<u64>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct UiMemory {
    /// PSS of the whole browser process tree; `None` until first sampled.
    pub bytes: Option<u64>,
    pub system_bytes: Option<u64>,
    pub live: usize,
    pub frozen: usize,
    pub sleeping: usize,
    /// Loaded tabs not on screen (what "Sleep other tabs" would freeze).
    pub hidden: usize,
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
    /// The sidebar's menu (Ctrl+Shift+N does the same).
    NewPrivateWindow,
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
    SwitchWorkspace {
        workspace: u64,
    },
    NewWorkspace,
    /// The sidebar wants the keyboard (a name field opened).
    FocusSidebar,
    RenameWorkspace {
        workspace: u64,
        name: String,
    },
    /// Set a workspace's colour and icon (`None` restores the default).
    WorkspaceStyle {
        workspace: u64,
        color: Option<u8>,
        icon: Option<String>,
    },
    /// Delete a workspace and close its tabs (the page asks first).
    DeleteWorkspace {
        workspace: u64,
    },
    MoveToWorkspace {
        tab: u64,
        workspace: u64,
    },
    /// Put a tab in a new group.
    NewGroup {
        tab: u64,
    },
    /// Put a tab in an existing group, or take it out of its group.
    SetGroup {
        tab: u64,
        group: Option<u64>,
    },
    RenameGroup {
        group: u64,
        name: String,
    },
    GroupColor {
        group: u64,
        color: u8,
    },
    CollapseGroup {
        group: u64,
        collapsed: bool,
    },
    /// Delete a group, keeping its tabs.
    Ungroup {
        group: u64,
    },
    CloseGroup {
        group: u64,
    },
    /// Drag and drop in the tab list: before `before` (or last), in `group`.
    MoveTab {
        tab: u64,
        before: Option<u64>,
        group: Option<u64>,
    },
    /// The answer to a permission request.
    Permission {
        id: u64,
        allow: bool,
    },
    /// Act on download `id` (its history id).
    Download {
        id: u64,
        action: DownloadAction,
    },
    /// Forget finished downloads in the sidebar; they stay in the history.
    ClearDownloads,
    /// Forget every finished download in the history; the files stay.
    ClearDownloadHistory,
    /// Open or close the downloads page.
    Downloads,
    DownloadsClose,
    /// Show the save dialog for each download.
    AskWhereToSave {
        on: bool,
    },
    /// The answer to "downloads are still running": close and cancel them
    /// (true), or keep the window open.
    CloseWarning {
        close: bool,
    },
    /// Bookmark the active page, or remove its bookmark (the toolbar star).
    Bookmark,
    /// Open the library page on a view, or close it if it shows that view.
    Library {
        view: LibraryView,
    },
    LibraryClose,
    /// The library page's search text changed.
    LibraryQuery {
        q: String,
    },
    /// Open a history entry or bookmark in a new tab.
    LibraryOpen {
        url: String,
    },
    HistoryRemove {
        url: String,
    },
    /// Forget the whole browsing history (the page asks first).
    HistoryClear,
    BookmarkRemove {
        id: u64,
    },
    BookmarkRename {
        id: u64,
        title: String,
    },
    /// Open or close the Settings page.
    Settings,
    SettingsClose,
    SetSearchEngine {
        engine: SearchEngine,
    },
    SetSleepAfter {
        after: SleepAfter,
    },
    /// Turn ad and tracker blocking on or off.
    SetAdBlocking {
        on: bool,
    },
    /// Fetch the filter lists now (after a failure).
    RefreshFilterLists,
    /// The new-tab page: open a site or bookmark here, or in a new tab.
    NewTabOpen {
        url: String,
        #[serde(default)]
        new_tab: bool,
    },
    /// The new-tab page: forget a most-visited site's history.
    NewTabRemoveSite {
        site: String,
    },
    /// Back to 100% (the toolbar's zoom level, clicked).
    ZoomReset,
    /// Open the find bar (or select its text if open).
    Find,
    /// The find bar's text changed: search afresh.
    FindQuery {
        q: String,
    },
    /// The next or previous match.
    FindStep {
        forward: bool,
    },
    FindClose,
    /// A page wants these sites' icons (`rb.icons`), keyed as
    /// `rb_session::icons::site_key`.
    Icons {
        sites: Vec<String>,
    },
    /// Reopen the last closed tab.
    ReopenTab,
    /// Print the active page.
    Print,
    /// Clear what is ticked, in this window's profile.
    ClearData {
        history: bool,
        downloads: bool,
        cookies: bool,
        cache: bool,
    },
}

/// The library page's two lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryView {
    #[default]
    History,
    Bookmarks,
}

/// What the find bar opens with.
#[derive(Debug, Serialize, PartialEq)]
pub struct UiFindBar {
    pub private: bool,
    /// The last search in this window, selected so typing replaces it.
    pub q: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadAction {
    Cancel,
    Pause,
    Resume,
    /// Resume a failed download, or download it again.
    Retry,
    /// Take it off the list; the file stays.
    Remove,
    /// Show it in the file manager (never open it).
    Show,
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
    rb_core::url::host(url).to_owned()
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

/// `url` is `input` without a scheme, sent to https by [`address`].
pub fn upgraded(input: &str, url: &str) -> bool {
    url.strip_prefix("https://") == Some(input.trim())
}

/// `a` and `b` are the same address, but for a trailing slash: Chromium
/// writes `https://host` as `https://host/`.
pub fn same_address(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The search results URL for `text`, with the search engine chosen in
/// Settings (Google by default).
pub fn search_url(text: &str) -> String {
    let prefix = crate::settings::get().search_engine.prefix();
    format!("{prefix}{}", query_encode(text.trim()))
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
        assert_eq!(
            parse_command(r#"{"cmd":"permission","id":3,"allow":false}"#).unwrap(),
            UiCommand::Permission {
                id: 3,
                allow: false
            }
        );
        assert!(parse_command(r#"{"cmd":"permission","id":3}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"download","id":9,"action":"retry"}"#).unwrap(),
            UiCommand::Download {
                id: 9,
                action: DownloadAction::Retry
            }
        );
        assert!(parse_command(r#"{"cmd":"download","id":9,"action":"open"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"close_warning","close":true}"#).unwrap(),
            UiCommand::CloseWarning { close: true }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"move_tab","tab":2,"before":null,"group":7}"#).unwrap(),
            UiCommand::MoveTab {
                tab: 2,
                before: None,
                group: Some(7)
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"set_group","tab":2,"group":null}"#).unwrap(),
            UiCommand::SetGroup {
                tab: 2,
                group: None
            }
        );
        assert!(parse_command(r#"{"cmd":"group_color","group":1,"color":300}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"workspace_style","workspace":2,"color":3,"icon":"📚"}"#)
                .unwrap(),
            UiCommand::WorkspaceStyle {
                workspace: 2,
                color: Some(3),
                icon: Some("📚".into())
            }
        );
        assert!(parse_command(r#"{"cmd":"rm_rf"}"#).is_err());
        assert!(parse_command("not json").is_err());
    }

    #[test]
    fn names_are_one_trimmed_line() {
        assert_eq!(clean_name("  Work\n stuff "), "Work  stuff");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(clean_name("\t"), "");
        assert_eq!(clean_name("Ünïcødé ✓"), "Ünïcødé ✓");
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
        assert!(upgraded(" info.cern.ch ", "https://info.cern.ch"));
        assert!(same_address(
            "https://info.cern.ch/",
            "https://info.cern.ch"
        ));
        assert!(!same_address(
            "https://info.cern.ch/a",
            "https://info.cern.ch"
        ));
        assert!(!upgraded("https://a.b", "https://a.b"));
        assert!(!upgraded("cats", "https://duckduckgo.com/?q=cats"));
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
            Some("https://www.google.com/search?q=borrow+checker+%26+lifetimes")
        );
        assert_eq!(
            to_url("javascript:alert(1)").as_deref(),
            Some("https://www.google.com/search?q=javascript%3Aalert%281%29")
        );
    }

    #[test]
    fn state_serializes_for_the_page() {
        let state = UiState {
            private: false,
            active: Some(1),
            url: "https://a.b/".into(),
            can_back: false,
            can_forward: false,
            blocked: 2,
            secure: true,
            shields: true,
            devtools: false,
            zoom: 100,
            can_reopen: false,
            tabs: vec![UiTab {
                id: 1,
                title: "</script><b>".into(),
                host: "a.b".into(),
                state: "active",
                audible: false,
                saved_fields: 0,
                pinned: false,
                keep_awake: false,
                group: Some(3),
            }],
            groups: vec![UiGroup {
                id: 3,
                name: "Docs".into(),
                color: 1,
                collapsed: false,
            }],
            workspace: 1,
            workspaces: vec![UiWorkspace {
                id: 1,
                name: "Main".into(),
                tabs: 1,
                color: None,
                icon: None,
            }],
            memory: UiMemory {
                bytes: None,
                system_bytes: Some(8),
                live: 1,
                frozen: 0,
                sleeping: 0,
                hidden: 0,
            },
            downloads: vec![],
            downloads_button: UiDownloadsButton::default(),
            downloads_open: false,
            prompt: None,
            close_warning: None,
            bookmarked: Some(false),
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains(r#""state":"active""#));
        // Titles are page-controlled; the page renders them with textContent.
        assert!(json.contains(r#""title":"</script><b>""#));
    }

    #[test]
    fn settings_commands_parse() {
        assert_eq!(
            parse_command(r#"{"cmd":"settings"}"#).unwrap(),
            UiCommand::Settings
        );
        assert_eq!(
            parse_command(r#"{"cmd":"set_search_engine","engine":"brave"}"#).unwrap(),
            UiCommand::SetSearchEngine {
                engine: SearchEngine::Brave
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"set_sleep_after","after":"never"}"#).unwrap(),
            UiCommand::SetSleepAfter {
                after: SleepAfter::Never
            }
        );
        assert_eq!(
            parse_command(
                r#"{"cmd":"clear_data","history":true,"downloads":false,"cookies":true,"cache":false}"#
            )
            .unwrap(),
            UiCommand::ClearData { history: true, downloads: false, cookies: true, cache: false }
        );
        assert!(parse_command(r#"{"cmd":"set_search_engine","engine":"altavista"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"set_ad_blocking","on":false}"#).unwrap(),
            UiCommand::SetAdBlocking { on: false }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"refresh_filter_lists"}"#).unwrap(),
            UiCommand::RefreshFilterLists
        );
    }

    #[test]
    fn parses_new_tab_commands() {
        assert_eq!(
            parse_command(r#"{"cmd":"new_tab_open","url":"https://a.example/"}"#).unwrap(),
            UiCommand::NewTabOpen {
                url: "https://a.example/".into(),
                new_tab: false
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"new_tab_open","url":"https://a.example/","new_tab":true}"#)
                .unwrap(),
            UiCommand::NewTabOpen {
                url: "https://a.example/".into(),
                new_tab: true
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"new_tab_remove_site","site":"a.example"}"#).unwrap(),
            UiCommand::NewTabRemoveSite {
                site: "a.example".into()
            }
        );
        assert!(is_new_tab("about:blank") && is_new_tab(""));
        assert!(!is_new_tab("https://a.example/"));
    }

    #[test]
    fn parses_everyday_commands() {
        assert_eq!(
            parse_command(r#"{"cmd":"zoom_reset"}"#).unwrap(),
            UiCommand::ZoomReset
        );
        assert_eq!(parse_command(r#"{"cmd":"find"}"#).unwrap(), UiCommand::Find);
        assert_eq!(
            parse_command(r#"{"cmd":"find_query","q":"needle"}"#).unwrap(),
            UiCommand::FindQuery { q: "needle".into() }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"find_step","forward":false}"#).unwrap(),
            UiCommand::FindStep { forward: false }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"find_close"}"#).unwrap(),
            UiCommand::FindClose
        );
        assert_eq!(
            parse_command(r#"{"cmd":"icons","sites":["github.com"]}"#).unwrap(),
            UiCommand::Icons {
                sites: vec!["github.com".into()]
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"reopen_tab"}"#).unwrap(),
            UiCommand::ReopenTab
        );
        assert_eq!(
            parse_command(r#"{"cmd":"print"}"#).unwrap(),
            UiCommand::Print
        );
    }

    #[test]
    fn choices_carry_the_values_the_page_sends_back() {
        let engines = UiChoice::list(&SearchEngine::ALL, SearchEngine::name);
        assert_eq!(
            engines[0],
            UiChoice {
                id: "google".into(),
                name: "Google"
            }
        );
        let sleep = UiChoice::list(&SleepAfter::ALL, SleepAfter::name);
        assert_eq!(sleep.last().unwrap().id, "never");
        for c in engines {
            let json = format!(r#"{{"cmd":"set_search_engine","engine":"{}"}}"#, c.id);
            assert!(parse_command(&json).is_ok(), "{json}");
        }
    }

    #[test]
    fn library_commands_parse() {
        assert_eq!(
            parse_command(r#"{"cmd":"library","view":"bookmarks"}"#).unwrap(),
            UiCommand::Library {
                view: LibraryView::Bookmarks
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"bookmark_rename","id":3,"title":"x"}"#).unwrap(),
            UiCommand::BookmarkRename {
                id: 3,
                title: "x".into()
            }
        );
        assert!(parse_command(r#"{"cmd":"library","view":"cookies"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"cmd":"new_private_window"}"#).unwrap(),
            UiCommand::NewPrivateWindow
        );
    }

    #[test]
    fn icons_are_short_symbols() {
        assert_eq!(clean_icon("💼").as_deref(), Some("💼"));
        assert_eq!(clean_icon("👩‍💻").as_deref(), Some("👩‍💻"), "ZWJ sequence");
        assert_eq!(clean_icon("W").as_deref(), Some("W"));
        assert_eq!(clean_icon(""), None);
        assert_eq!(clean_icon("a b"), None);
        assert_eq!(clean_icon("<b>"), None);
        assert_eq!(clean_icon("\n"), None);
        assert_eq!(clean_icon("abcdefghi"), None);
        assert_eq!(clean_icon(&"💼".repeat(5)), None, "over 16 bytes");
    }
}
