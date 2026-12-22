//! The command bar (Ctrl+K), pure part: what it lists for a query, and what
//! choosing an entry does. No CEF here, so it is unit-tested everywhere.
//!
//! One box for everything: switch to an open tab, open an address, search,
//! or run a browser command. Entries are ranked by a small fuzzy matcher
//! (letters in order, bonuses for word starts and runs, prefix and substring).

use crate::ui;
use serde::Serialize;

/// Most entries shown at once (the search entry comes on top of these).
const MAX_ITEMS: usize = 7;
/// Tabs listed for an empty query.
const RECENT_TABS: usize = 6;

/// What the command bar knows about an open tab.
#[derive(Debug, Clone)]
pub struct PaletteTab {
    pub id: u64,
    pub title: String,
    pub url: String,
    /// As in the sidebar: `active`, `hidden`, `frozen`, `sleeping`, `unloaded`.
    pub state: &'static str,
}

/// The browser state the command bar depends on.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub tabs: Vec<PaletteTab>,
    pub active: Option<u64>,
    pub can_back: bool,
    pub can_forward: bool,
    pub active_pinned: bool,
    pub active_keep_awake: bool,
    pub devtools_open: bool,
    /// Workspaces other than the current one: (id, name).
    pub other_workspaces: Vec<(u64, String)>,
    /// The active tab shows a web page (so it can be bookmarked).
    pub active_web: bool,
    pub active_bookmarked: bool,
    /// The active page is zoomed in or out.
    pub zoomed: bool,
    /// A closed tab can be reopened.
    pub can_reopen: bool,
    /// Bookmarks and history pages matching the query, best first, as the
    /// shell found them (none in a private window for history).
    pub pages: Vec<PalettePage>,
}

/// A bookmark or visited page offered for the query.
#[derive(Clone)]
pub struct PalettePage {
    pub bookmark: bool,
    pub title: String,
    pub url: String,
}

impl std::fmt::Debug for PalettePage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Titles and URLs are browsing data: never in logs.
        f.debug_struct("PalettePage")
            .field("bookmark", &self.bookmark)
            .finish_non_exhaustive()
    }
}

/// One entry, as the command bar page renders it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    /// Stable key sent back when the entry is chosen: `tab:3`, `cmd:reload`,
    /// `open`, `search`.
    pub id: String,
    /// `tab`, `command`, `open` or `search`.
    pub kind: &'static str,
    pub title: String,
    pub detail: String,
    /// Shortcut or action label shown on the right.
    pub hint: String,
    /// For tabs: the host, used for the letter icon.
    pub host: String,
    /// For tabs: lifecycle state; for commands: icon name.
    pub icon: &'static str,
}

/// What choosing an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Activate(u64),
    Workspace(u64),
    /// Open this URL in a new tab.
    Open(String),
    Command(Cmd),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    NewTab,
    CloseTab,
    Reload,
    Back,
    Forward,
    TogglePin,
    ToggleKeepAwake,
    SleepOthers,
    DevTools,
    NewGroup,
    NewWorkspace,
    NewPrivateWindow,
    ForgetPermissions,
    Downloads,
    History,
    Bookmarks,
    ToggleBookmark,
    Settings,
    Find,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ReopenTab,
    Print,
}

struct CommandSpec {
    cmd: Cmd,
    key: &'static str,
    /// Extra words the command answers to.
    keywords: &'static str,
    hint: &'static str,
}

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        cmd: Cmd::NewTab,
        key: "new_tab",
        keywords: "open create blank",
        hint: "Ctrl T",
    },
    CommandSpec {
        cmd: Cmd::CloseTab,
        key: "close_tab",
        keywords: "remove quit",
        hint: "Ctrl W",
    },
    CommandSpec {
        cmd: Cmd::Reload,
        key: "reload",
        keywords: "refresh",
        hint: "Ctrl R",
    },
    CommandSpec {
        cmd: Cmd::Back,
        key: "back",
        keywords: "previous history",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::Forward,
        key: "forward",
        keywords: "next history",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::TogglePin,
        key: "pin",
        keywords: "pinned favourite favorite",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::ToggleKeepAwake,
        key: "keep_awake",
        keywords: "never sleep awake suspend",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::SleepOthers,
        key: "sleep_others",
        keywords: "freeze memory suspend free",
        hint: "Ctrl ⇧ S",
    },
    CommandSpec {
        cmd: Cmd::DevTools,
        key: "devtools",
        keywords: "inspect console developer elements debug",
        hint: "F12",
    },
    CommandSpec {
        cmd: Cmd::NewGroup,
        key: "new_group",
        keywords: "group organize folder",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::NewWorkspace,
        key: "new_workspace",
        keywords: "workspace space create profile",
        hint: "",
    },
    CommandSpec {
        cmd: Cmd::NewPrivateWindow,
        key: "new_private_window",
        keywords: "private incognito window forget",
        hint: "Ctrl ⇧ N",
    },
    CommandSpec {
        cmd: Cmd::Downloads,
        key: "downloads",
        keywords: "download files saved history",
        hint: "Ctrl J",
    },
    CommandSpec {
        cmd: Cmd::History,
        key: "history",
        keywords: "visited pages recent",
        hint: "Ctrl H",
    },
    CommandSpec {
        cmd: Cmd::Bookmarks,
        key: "bookmarks",
        keywords: "favourites favorites saved",
        hint: "Ctrl ⇧ O",
    },
    CommandSpec {
        cmd: Cmd::Settings,
        key: "settings",
        keywords: "preferences options search engine clear data cookies cache privacy sleep",
        hint: "Ctrl ,",
    },
    CommandSpec {
        cmd: Cmd::ToggleBookmark,
        key: "bookmark",
        keywords: "star save favourite favorite",
        hint: "Ctrl D",
    },
    CommandSpec {
        cmd: Cmd::Find,
        key: "find",
        keywords: "search text page word",
        hint: "Ctrl F",
    },
    CommandSpec {
        cmd: Cmd::ZoomIn,
        key: "zoom_in",
        keywords: "bigger larger magnify text size",
        hint: "Ctrl +",
    },
    CommandSpec {
        cmd: Cmd::ZoomOut,
        key: "zoom_out",
        keywords: "smaller text size",
        hint: "Ctrl -",
    },
    CommandSpec {
        cmd: Cmd::ZoomReset,
        key: "zoom_reset",
        keywords: "actual size 100 reset zoom",
        hint: "Ctrl 0",
    },
    CommandSpec {
        cmd: Cmd::ReopenTab,
        key: "reopen_tab",
        keywords: "restore undo closed tab",
        hint: "Ctrl ⇧ T",
    },
    CommandSpec {
        cmd: Cmd::Print,
        key: "print",
        keywords: "printer paper pdf",
        hint: "Ctrl P",
    },
    CommandSpec {
        cmd: Cmd::ForgetPermissions,
        key: "forget_permissions",
        keywords: "permissions camera microphone location reset site",
        hint: "",
    },
];

impl CommandSpec {
    /// The title in this context, or `None` when the command does not apply.
    fn title(&self, ctx: &Context) -> Option<&'static str> {
        let tab = ctx.active.is_some();
        Some(match self.cmd {
            Cmd::NewTab => "New tab",
            Cmd::CloseTab if tab => "Close tab",
            Cmd::Reload if tab => "Reload page",
            Cmd::Back if ctx.can_back => "Go back",
            Cmd::Forward if ctx.can_forward => "Go forward",
            Cmd::TogglePin if tab => {
                if ctx.active_pinned {
                    "Unpin tab"
                } else {
                    "Pin tab"
                }
            }
            Cmd::ToggleKeepAwake if tab => {
                if ctx.active_keep_awake {
                    "Allow this tab to sleep"
                } else {
                    "Never sleep this tab"
                }
            }
            Cmd::SleepOthers if ctx.tabs.len() > 1 => "Sleep other tabs",
            Cmd::DevTools if tab => {
                if ctx.devtools_open {
                    "Close DevTools"
                } else {
                    "Open DevTools"
                }
            }
            Cmd::NewGroup if tab && !ctx.active_pinned => "Add tab to a new group",
            Cmd::NewWorkspace => "New workspace",
            Cmd::NewPrivateWindow => "New private window",
            Cmd::ForgetPermissions if tab => "Forget permissions for this site",
            Cmd::Downloads => "Show downloads",
            Cmd::History => "Show history",
            Cmd::Bookmarks => "Show bookmarks",
            Cmd::Settings => "Open settings",
            Cmd::Find if ctx.active_web => "Find in page",
            Cmd::ZoomIn if ctx.active_web => "Zoom in",
            Cmd::ZoomOut if ctx.active_web => "Zoom out",
            Cmd::ZoomReset if ctx.active_web && ctx.zoomed => "Reset zoom",
            Cmd::ReopenTab if ctx.can_reopen => "Reopen closed tab",
            Cmd::Print if ctx.active_web => "Print page",
            Cmd::ToggleBookmark if ctx.active_web => {
                if ctx.active_bookmarked {
                    "Remove bookmark"
                } else {
                    "Bookmark this page"
                }
            }
            _ => return None,
        })
    }

    fn item(&self, title: &str) -> Item {
        Item {
            id: format!("cmd:{}", self.key),
            kind: "command",
            title: title.to_owned(),
            detail: String::new(),
            hint: self.hint.to_owned(),
            host: String::new(),
            icon: self.key,
        }
    }
}

fn tab_item(t: &PaletteTab) -> Item {
    let url = ui::display_url(&t.url);
    let (title, detail) = if t.title.is_empty() {
        (url, String::new())
    } else {
        (t.title.clone(), url)
    };
    Item {
        id: format!("tab:{}", t.id),
        kind: "tab",
        title,
        detail,
        hint: "Switch to tab".into(),
        host: ui::host_of(&t.url),
        icon: t.state,
    }
}

fn page_item(p: &PalettePage) -> Item {
    let url = ui::display_url(&p.url);
    let (title, detail) = if p.title.is_empty() {
        (url, String::new())
    } else {
        (p.title.clone(), url)
    };
    Item {
        id: format!("url:{}", p.url),
        kind: if p.bookmark { "bookmark" } else { "history" },
        title,
        detail,
        hint: "New tab".into(),
        host: ui::host_of(&p.url),
        icon: if p.bookmark { "bookmark" } else { "history" },
    }
}

fn workspace_item(id: u64, name: &str) -> Item {
    Item {
        id: format!("ws:{id}"),
        kind: "workspace",
        title: format!("Switch to {name}"),
        detail: "Workspace".into(),
        hint: String::new(),
        host: String::new(),
        icon: "workspace",
    }
}

/// The entries for `query`, best first.
pub fn results(query: &str, ctx: &Context) -> Vec<Item> {
    let q = query.trim();
    if q.is_empty() {
        let mut items: Vec<Item> = ctx
            .tabs
            .iter()
            .filter(|t| Some(t.id) != ctx.active)
            .take(RECENT_TABS)
            .map(tab_item)
            .collect();
        items.extend(
            COMMANDS
                .iter()
                .filter(|c| c.cmd == Cmd::NewTab)
                .map(|c| c.item("New tab")),
        );
        return items;
    }

    let lower = q.to_lowercase();
    let mut scored: Vec<(i32, u8, Item)> = Vec::new();
    for t in &ctx.tabs {
        let by_title = fuzzy(q, &t.title);
        let by_url = fuzzy(q, &ui::display_url(&t.url)).map(|s| s - 2);
        if let Some(score) = by_title.max(by_url).filter(|s| *s >= MIN_SCORE) {
            // The tab already showing is the least useful one to switch to.
            let score = if Some(t.id) == ctx.active {
                score - 15
            } else {
                score
            };
            scored.push((score, 0, tab_item(t)));
        }
    }
    for c in COMMANDS {
        let Some(title) = c.title(ctx) else { continue };
        let by_title = fuzzy(q, title);
        // Keywords match by prefix only: fuzzy matching on short words
        // finds too much ("for" in "favourite").
        let by_keyword = c
            .keywords
            .split(' ')
            .any(|k| k.starts_with(&lower))
            .then_some(20);
        if let Some(score) = by_title.max(by_keyword).filter(|s| *s >= MIN_SCORE) {
            scored.push((score, 1, c.item(title)));
        }
    }
    for (id, name) in &ctx.other_workspaces {
        let by_name = fuzzy(q, name);
        let by_word = "workspace".starts_with(&lower).then_some(15);
        if let Some(score) = by_name.max(by_word).filter(|s| *s >= MIN_SCORE) {
            scored.push((score, 2, workspace_item(*id, name)));
        }
    }
    // Already ranked by the library; an open tab for the same page wins.
    let mut seen = std::collections::HashSet::new();
    let pages = ctx
        .pages
        .iter()
        .filter(|p| !ctx.tabs.iter().any(|t| t.url == p.url) && seen.insert(&p.url));
    for (i, p) in pages.enumerate() {
        let base = if p.bookmark { 32 } else { 28 };
        scored.push((base - i32::try_from(i).unwrap_or(20), 3, page_item(p)));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    let mut items = Vec::with_capacity(MAX_ITEMS + 2);
    let address = ui::address(q);
    if let Some(url) = &address {
        items.push(Item {
            id: "open".into(),
            kind: "open",
            title: format!("Open {}", ui::display_url(url)),
            detail: url.clone(),
            hint: "New tab".into(),
            host: ui::host_of(url),
            icon: "open",
        });
    }
    items.extend(scored.into_iter().take(MAX_ITEMS).map(|(_, _, item)| item));
    items.push(Item {
        id: "search".into(),
        kind: "search",
        title: format!("Search for “{q}”"),
        detail: crate::settings::get().search_engine.name().into(),
        hint: "New tab".into(),
        host: String::new(),
        icon: "search",
    });
    items
}

/// What choosing entry `id` does, for the query it was chosen from.
/// `None` for an id that is stale or not one of ours.
pub fn resolve(id: &str, query: &str, ctx: &Context) -> Option<Action> {
    if let Some(n) = id.strip_prefix("tab:") {
        let n: u64 = n.parse().ok()?;
        return ctx
            .tabs
            .iter()
            .any(|t| t.id == n)
            .then_some(Action::Activate(n));
    }
    if let Some(n) = id.strip_prefix("ws:") {
        let n: u64 = n.parse().ok()?;
        return ctx
            .other_workspaces
            .iter()
            .any(|(id, _)| *id == n)
            .then_some(Action::Workspace(n));
    }
    if let Some(url) = id.strip_prefix("url:") {
        // Only a page we offered, and only a web page.
        return (rb_core::url::is_web(url) && ctx.pages.iter().any(|p| p.url == url))
            .then(|| Action::Open(url.to_owned()));
    }
    if let Some(key) = id.strip_prefix("cmd:") {
        let spec = COMMANDS.iter().find(|c| c.key == key)?;
        spec.title(ctx)?;
        return Some(Action::Command(spec.cmd));
    }
    match id {
        "open" => ui::address(query).map(Action::Open),
        "search" => {
            let q = query.trim();
            (!q.is_empty()).then(|| Action::Open(ui::search_url(q)))
        }
        _ => None,
    }
}

/// Weaker fuzzy matches are letters scattered across unrelated words
/// ("git" in "Forget permissions for this site" scores 1).
const MIN_SCORE: i32 = 5;

/// Fuzzy match score of `query` in `text`, or `None` if the letters of the
/// query (spaces ignored) do not all appear in order.
pub fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return None;
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    for (i, &c) in t.iter().enumerate() {
        if qi == q.len() {
            break;
        }
        if c != q[qi] {
            continue;
        }
        score += 1;
        if i == 0 || !t[i - 1].is_alphanumeric() {
            score += 8; // start of a word
        }
        match prev {
            Some(p) if p + 1 == i => score += 5, // a run
            Some(p) => score -= i32::try_from((i - p - 1).min(5)).unwrap_or(5),
            None => {}
        }
        prev = Some(i);
        qi += 1;
    }
    if qi < q.len() {
        return None;
    }
    let ql = query.trim().to_lowercase();
    let tl = text.to_lowercase();
    if tl.starts_with(&ql) {
        score += 20;
    } else if tl.contains(&ql) {
        score += 10;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        let tab = |id, title: &str, url: &str| PaletteTab {
            id,
            title: title.into(),
            url: url.into(),
            state: "hidden",
        };
        Context {
            tabs: vec![
                tab(1, "Tanmay Sarkar — The Ride", "https://tanmaysarkar.dev/"),
                tab(
                    2,
                    "The Rust Programming Language",
                    "https://doc.rust-lang.org/book/",
                ),
                tab(
                    3,
                    "Form with unsaved work",
                    "http://127.0.0.1:8765/form.html",
                ),
            ],
            active: Some(3),
            can_back: false,
            ..Context::default()
        }
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn empty_query_lists_other_tabs_then_new_tab() {
        assert_eq!(
            ids(&results("  ", &ctx())),
            vec!["tab:1", "tab:2", "cmd:new_tab"]
        );
    }

    #[test]
    fn finds_tabs_by_title_and_url() {
        let items = results("rust", &ctx());
        assert_eq!(items[0].id, "tab:2");
        assert_eq!(items.last().unwrap().id, "search");
        assert_eq!(results("tanmay", &ctx())[0].id, "tab:1");
        assert_eq!(
            results("rust-lang", &ctx())[0].id,
            "tab:2",
            "no dot: not a host"
        );
        assert_eq!(results("rust-lang.org", &ctx())[0].id, "open");
        assert!(ids(&results("rust-lang.org", &ctx())).contains(&"tab:2"));
    }

    #[test]
    fn finds_commands_by_name_and_keyword() {
        assert_eq!(results("devt", &ctx())[0].id, "cmd:devtools");
        assert_eq!(results("inspect", &ctx())[0].id, "cmd:devtools");
        assert_eq!(results("incognito", &ctx())[0].id, "cmd:new_private_window");
        assert_eq!(results("camera", &ctx())[0].id, "cmd:forget_permissions");
        assert_eq!(results("downloads", &ctx())[0].id, "cmd:downloads");
        assert_eq!(results("pin", &ctx())[0].title, "Pin tab");
        assert_eq!(results("sleep", &ctx())[0].id, "cmd:sleep_others");
        assert!(
            !ids(&results("back", &ctx())).contains(&"cmd:back"),
            "no history"
        );
        assert!(
            !ids(&results("for", &ctx())).contains(&"cmd:pin"),
            "keywords match by prefix"
        );
    }

    #[test]
    fn addresses_open_and_words_search() {
        let c = ctx();
        let items = results("example.com", &c);
        assert_eq!(items[0].id, "open");
        assert_eq!(
            resolve("open", "example.com", &c),
            Some(Action::Open("https://example.com".into()))
        );
        assert_eq!(resolve("open", "rust ownership", &c), None);
        assert_eq!(
            resolve("search", "rust ownership", &c),
            Some(Action::Open(
                "https://www.google.com/search?q=rust+ownership".into()
            ))
        );
    }

    #[test]
    fn resolve_checks_ids_against_the_context() {
        let c = ctx();
        assert_eq!(resolve("tab:2", "", &c), Some(Action::Activate(2)));
        assert_eq!(resolve("tab:99", "", &c), None);
        assert_eq!(
            resolve("cmd:reload", "", &c),
            Some(Action::Command(Cmd::Reload))
        );
        assert_eq!(resolve("cmd:back", "", &c), None, "not available");
        assert_eq!(resolve("cmd:rm_rf", "", &c), None);
        assert_eq!(resolve("tab:x", "", &c), None);
    }

    #[test]
    fn other_workspaces_can_be_switched_to() {
        let mut c = ctx();
        c.other_workspaces = vec![(9, "Work".into())];
        let items = results("work", &c);
        assert!(
            items
                .iter()
                .any(|i| i.id == "ws:9" && i.title == "Switch to Work")
        );
        assert_eq!(resolve("ws:9", "work", &c), Some(Action::Workspace(9)));
        assert_eq!(resolve("ws:8", "work", &c), None);
        assert!(
            results("new work", &c)
                .iter()
                .any(|i| i.id == "cmd:new_workspace")
        );
        assert!(results("group", &c).iter().any(|i| i.id == "cmd:new_group"));
    }

    #[test]
    fn bookmarks_and_history_open_in_a_new_tab() {
        let mut c = ctx();
        let page = |bookmark, title: &str, url: &str| PalettePage {
            bookmark,
            title: title.into(),
            url: url.into(),
        };
        c.pages = vec![
            page(true, "Ferris", "https://rustacean.net/"),
            page(false, "Ferris again", "https://rustacean.net/"),
            page(false, "Open already", "https://doc.rust-lang.org/book/"),
            page(false, "Crates", "https://crates.io/"),
        ];
        let items = results("ferris", &c);
        let pages: Vec<_> = items.iter().filter(|i| i.id.starts_with("url:")).collect();
        assert_eq!(pages.len(), 2, "deduplicated, open tab skipped");
        assert_eq!(pages[0].kind, "bookmark");
        assert_eq!(pages[1].id, "url:https://crates.io/");
        assert_eq!(
            resolve("url:https://crates.io/", "ferris", &c),
            Some(Action::Open("https://crates.io/".into()))
        );
        assert_eq!(resolve("url:https://evil.example/", "", &c), None);
        c.pages.push(page(false, "x", "javascript:alert(1)"));
        assert_eq!(resolve("url:javascript:alert(1)", "", &c), None);

        // The shell gives only pages that match the query.
        c.pages.clear();
        assert!(!ids(&results("bookmark", &c)).contains(&"cmd:bookmark"));
        c.active_web = true;
        assert_eq!(results("bookmark", &c)[0].title, "Bookmark this page");
        c.active_bookmarked = true;
        assert_eq!(results("star", &c)[0].title, "Remove bookmark");
        assert_eq!(results("history", &c)[0].id, "cmd:history");
    }

    #[test]
    fn fuzzy_prefers_word_starts_and_runs() {
        assert!(fuzzy("rpl", "Rust Programming Language") > fuzzy("rpl", "bureau of parallel"));
        assert!(fuzzy("form", "Form with unsaved work") > fuzzy("form", "platform news"));
        assert_eq!(fuzzy("xyz", "Rust"), None);
        assert!(fuzzy("git", "Forget permissions for this site") < Some(MIN_SCORE));
        assert!(fuzzy("tub", "YouTube") >= Some(MIN_SCORE));
        assert!(fuzzy("x", "Firefox") >= Some(MIN_SCORE));
        assert_eq!(fuzzy("", "Rust"), None);
    }

    #[test]
    fn page_commands_need_a_web_page() {
        // Each command, found by a word of its title.
        let has = |ctx: &Context, id: &str, q: &str| ids(&results(q, ctx)).contains(&id);
        let mut c = ctx();
        assert!(!has(&c, "cmd:find", "find"), "not on a non-web page");
        assert!(!has(&c, "cmd:print", "print"));
        assert!(!has(&c, "cmd:reopen_tab", "reopen"), "nothing closed yet");
        c.active_web = true;
        c.can_reopen = true;
        assert!(has(&c, "cmd:find", "find") && has(&c, "cmd:print", "print"));
        assert!(has(&c, "cmd:zoom_in", "zoom in") && has(&c, "cmd:zoom_out", "zoom out"));
        assert!(has(&c, "cmd:reopen_tab", "reopen"));
        assert!(!has(&c, "cmd:zoom_reset", "reset"), "only when zoomed");
        c.zoomed = true;
        assert!(has(&c, "cmd:zoom_reset", "reset"));
    }
}
