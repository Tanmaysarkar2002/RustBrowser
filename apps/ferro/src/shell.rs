//! The CEF-backed shell (Linux). See `main.rs` for usage.

use crate::corners::{self, Corner};
use crate::downloads::DownloadStore;
use crate::library::Library;
use crate::palette::{self, Action, Cmd};
use crate::scenario::Scenario;
use crate::settings;
use crate::ui::{self, UiCommand, UiGroup, UiMemory, UiState, UiTab, UiWorkspace};
use cef::*;
use rb_browser::Browser;
use rb_core::{GroupId, Millis, Pressure, TabId, WorkspaceId};
use rb_engine::{Command, Engine};
use rb_engine_cef::{
    CefEngine, ContentStyle, Shared, Shortcut, UI_MESSAGE_PREFIX, WindowKey, Zoom,
};
use rb_lifecycle::{Policy, SystemInfo};
use rb_privacy::PrivacyEngine;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

const UI_WIDTH: i32 = 260;
const TICK_MS: i64 = 1_000;
const QUIT_TICK_MS: i64 = 20;
/// Run the lifecycle planner every N ticks.
const PLAN_EVERY_TICKS: u32 = 30;
/// Sample memory (for the sidebar meter and the planner) every N ticks.
const MEMORY_EVERY_TICKS: u32 = 5;
const SIDEBAR_HTML: &str = include_str!("ui/sidebar.html");
const TOOLBAR_HTML: &str = include_str!("ui/toolbar.html");
const PALETTE_HTML: &str = include_str!("ui/palette.html");
const DOWNLOADS_HTML: &str = include_str!("ui/downloads.html");
const LIBRARY_HTML: &str = include_str!("ui/library.html");
const SETTINGS_HTML: &str = include_str!("ui/settings.html");
const NEW_TAB_HTML: &str = include_str!("ui/newtab.html");
const FIND_HTML: &str = include_str!("ui/find.html");
/// Pasted into the pages that show sites (letter tiles and icons).
const SITE_JS: &str = include_str!("ui/site.js");

/// A UI page's HTML as served: with the message prefix and shared script.
fn ui_html(html: &str) -> String {
    html.replace("%RB_UI_PREFIX%", UI_MESSAGE_PREFIX)
        .replace("/*%RB_SITE_JS%*/", SITE_JS)
}
/// The find bar, hanging from the page's top right corner.
const FIND_WIDTH: i32 = 380;
const FIND_HEIGHT: i32 = 44;
const FIND_MARGIN: i32 = 16;
/// Closed tabs kept per window for Ctrl+Shift+T.
const CLOSED_TABS_KEPT: usize = 20;
const PALETTE_WIDTH: i32 = 620;
/// Gap between the toolbar and the command bar.
const PALETTE_TOP: i32 = 28;
const TOOLBAR_HEIGHT: i32 = 48;
/// The page sits in a card with rounded corners, this far from the window
/// edges (the sidebar and toolbar have their own padding on the other sides).
const CARD_RADIUS: i32 = 10;
const CARD_GAP: i32 = 8;
/// The window background around the card: `--ground` in the UI pages.
const GROUND: u32 = 0xFFE9_E8E4;
/// The same in private windows (`body.private` in the UI pages).
const PRIVATE_GROUND: u32 = 0xFFE4_E0EE;
/// Save the session at most this often while it keeps changing.
const SESSION_SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// At quit, how long open tabs get to hand over their snapshots before the
/// window closes anyway. Each page has 2 s (the engine's limit); they run
/// side by side.
const QUIT_SNAPSHOT_LIMIT: Duration = Duration::from_secs(3);

struct Config {
    /// `--urls`: opened as new tabs (after the restored session); the first is shown.
    urls: Vec<String>,
    /// The session file, or `None` with `--no-session` and in scenarios.
    session: Option<PathBuf>,
    /// Encrypts page state in the session (ADR 0009). `None` with
    /// `--no-page-state`, or when the OS keychain cannot give a key: page
    /// state then stays in memory only.
    page_state_key: Option<rb_vault::Key>,
    home: String,
    style: ContentStyle,
    privacy: Option<Arc<PrivacyEngine>>,
    /// `--scenario=s2`: run a scripted measurement instead of normal browsing.
    scenario: Option<String>,
    scenario_out: String,
    /// Lifecycle policy, with `--freeze-after`, `--discard-after` (seconds)
    /// and `--keep-warm` overrides for testing.
    policy: Policy,
}

impl Config {
    /// The settings for a new window. The main window takes the command
    /// line's URLs, session and scenario (once); a private window gets none
    /// of them, so it starts empty and saves nothing.
    fn for_window(&mut self, private: bool) -> Config {
        let main = !private;
        Config {
            urls: if main {
                std::mem::take(&mut self.urls)
            } else {
                Vec::new()
            },
            session: if main { self.session.take() } else { None },
            page_state_key: if main {
                self.page_state_key.clone()
            } else {
                None
            },
            home: self.home.clone(),
            style: self.style,
            privacy: self.privacy.clone(),
            scenario: if main { self.scenario.take() } else { None },
            scenario_out: self.scenario_out.clone(),
            policy: self.policy.clone(),
        }
    }
}

/// Everything the shell owns. Lives on CEF's UI thread only.
struct Shell {
    browser: Browser<CefEngine>,
    /// The sidebar (tabs, memory) and the toolbar (navigation, address).
    /// The toolbar and the command bar are child windows of the sidebar's
    /// page, so all three share one renderer process; they arrive once the
    /// sidebar has loaded (see `open_ui_children`).
    ui: BrowserView,
    toolbar: Option<BrowserView>,
    /// Where the toolbar goes when it arrives.
    toolbar_slot: Panel,
    /// The sidebar has been asked to open the other UI views.
    ui_children_asked: bool,
    window: Window,
    workspace: WorkspaceId,
    home: String,
    started: Instant,
    ticks: u32,
    last_memory: Option<u64>,
    last_pressure: Pressure,
    system_memory: Option<u64>,
    /// The UI page has loaded (it sent `ready`); before that, state is not pushed.
    ui_ready: bool,
    /// Last state JSON sent to the UI, to skip identical updates.
    ui_sent: String,
    scenario: Option<Scenario>,
    scenario_out: String,
    /// Set inside `tick`; the window is closed once `APP` is no longer borrowed,
    /// because CEF calls `can_close` synchronously from `Window::close`.
    close_requested: bool,
    /// Which window this is (see `with_shell`).
    key: WindowKey,
    /// A private window: its tabs use an in-memory profile, and nothing of
    /// it is saved (ADR 0010).
    private: bool,
    /// Set once the window's close has started. Browsers close
    /// asynchronously, so `can_close` refuses until they are gone and the
    /// tick task retries.
    closing: Cell<bool>,
    /// The window was asked to close; open tabs are snapshotted first.
    quit_asked: Cell<bool>,
    /// When the quit snapshots started, and so when to stop waiting.
    quit_deadline: Option<Instant>,
    session: Option<SessionFile>,
    palette: Option<Palette>,
    /// The downloads page: a UI view over the tab content, hidden until
    /// opened (Ctrl+J, the toolbar button, the command bar).
    downloads_page: Option<DownloadsPage>,
    /// History and bookmarks (Ctrl+H, Ctrl+Shift+O): like the downloads page.
    library_page: Option<LibraryPage>,
    /// The Settings page (Ctrl+,, the logo's menu, the command bar).
    settings_page: Option<SettingsPage>,
    /// Over a blank tab: search, most-visited sites, bookmarks.
    new_tab_page: Option<NewTabPage>,
    /// Find in page (Ctrl+F).
    find_bar: Option<FindBar>,
    /// Recently closed tabs, the latest last (Ctrl+Shift+T). In memory only.
    closed_tabs: Vec<ClosedTab>,
    site_icons: SiteIcons,
    /// The sleep timing from Settings that this window's policy follows;
    /// another window may change it.
    sleep_after: settings::SleepAfter,
    /// This window's downloads and their history.
    downloads: DownloadStore,
    /// The window was asked to close with downloads running: the toolbar
    /// asks first. Holds how many were running.
    close_warning: Cell<Option<usize>>,
    /// Masks that round the page card's corners, in `Corner::ALL` order.
    corners: Vec<OverlayController>,
    /// The panel around the page card, and the card, for fullscreen.
    body: Panel,
    content: Panel,
    /// The window is showing a fullscreen page (sidebar and toolbar hidden).
    fullscreen: bool,
    /// Typed hosts sent to https by Ferro, by tab: the https address, and
    /// whether its load has started. If it fails, Ferro tries http.
    upgraded: HashMap<TabId, (String, bool)>,
    /// The last answer of `is_secure` for each tab.
    secure_seen: RefCell<HashMap<TabId, bool>>,
}

/// A UI page in a window overlay over the tab content, hidden until
/// opened: the command bar and the downloads page.
struct OverlayPage {
    /// Arrives after the sidebar loads (see `Shell::ui`).
    view: Option<BrowserView>,
    /// The overlay's content; the view goes in here.
    slot: Panel,
    overlay: OverlayController,
    open: bool,
}

impl OverlayPage {
    fn create(window: &Window) -> Option<Self> {
        let slot = panel_create(None)?;
        slot.set_to_fill_layout();
        let mut v = View::from(&slot);
        let overlay = window.add_overlay_view(Some(&mut v), DockingMode::CUSTOM, 1)?;
        overlay.set_visible(0);
        Some(Self {
            view: None,
            slot,
            overlay,
            open: false,
        })
    }

    /// Put the page's view in. False if it already has one.
    fn attach(&mut self, view: BrowserView) -> bool {
        if self.view.is_some() {
            return false;
        }
        self.slot.add_child_view(Some(&mut View::from(&view)));
        self.slot.layout();
        self.view = Some(view);
        true
    }

    /// Show it at `bounds`, with the keyboard.
    fn show(&mut self, bounds: &Rect) {
        self.overlay.set_bounds(Some(bounds));
        self.open = true;
        self.overlay.set_visible(1);
        if let Some(view) = &self.view {
            View::from(view).request_focus();
        }
    }

    /// Hide it. False if it was not open.
    fn hide(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.open = false;
        self.overlay.set_visible(0);
        true
    }

    fn run(&self, code: &str) {
        run_js(self.view.as_ref(), code);
    }
}

/// Run script in a UI view's page.
fn run_js(view: Option<&BrowserView>, code: &str) {
    if let Some(frame) = view.and_then(|v| v.browser()).and_then(|b| b.main_frame()) {
        frame.execute_java_script(Some(&CefString::from(code)), None, 0);
    }
}

/// The command bar (Ctrl+K).
struct Palette {
    page: OverlayPage,
    /// Content height reported by the page.
    height: i32,
    /// Screenshot requested for the backdrop, not yet arrived.
    backdrop: Option<i32>,
}

/// The downloads page (Ctrl+J, the toolbar button, the command bar).
struct DownloadsPage {
    page: OverlayPage,
    /// The history revision and "ask where to save" setting the page shows;
    /// `None` sends the next state whatever it is.
    shown: Option<(u64, bool)>,
}

/// The history and bookmarks page.
struct LibraryPage {
    page: OverlayPage,
    view: ui::LibraryView,
    /// The search box's text.
    q: String,
    /// The library revision, view and search the page shows; `None` sends
    /// the next state whatever it is.
    shown: Option<(u64, ui::LibraryView, String)>,
}

/// The Settings page.
struct SettingsPage {
    page: OverlayPage,
    /// The state it shows; `None` sends the next state whatever it is.
    shown: Option<String>,
}

/// The new-tab page, shown over the page while the active tab is blank.
struct NewTabPage {
    page: OverlayPage,
    /// What it shows: the library's revision and the search engine.
    shown: Option<(u64, settings::SearchEngine)>,
    /// The blank tab it is open over.
    tab: Option<rb_core::TabId>,
}

/// This window's part in site icons (the library keeps them; a private
/// window keeps its own in memory).
#[derive(Default)]
struct SiteIcons {
    /// Sites whose icon this window fetched or tried to, this run.
    tried: HashSet<String>,
    /// A private window's icons for sites the library has none for.
    private: rb_session::icons::Icons,
    /// Sites the pages asked for that have no icon yet.
    wanted: HashSet<String>,
    /// The library's icon revisions the pages have been sent.
    seen: (u64, u64),
    /// The icons each tab's page declared last, to fetch again if the
    /// library's icons are cleared.
    declared: HashMap<TabId, rb_engine_cef::IconUrl>,
}

/// Most sites one icon request may name.
const ICON_ASK_LIMIT: usize = 500;

/// The find bar, over the page's top right corner.
struct FindBar {
    page: OverlayPage,
    /// The search text. Kept when the bar closes, for the next Ctrl+F.
    q: String,
    /// The tab it searches.
    tab: Option<rb_core::TabId>,
    /// The match count it shows.
    shown: Option<rb_engine_cef::FindResult>,
}

/// A closed tab, to reopen.
struct ClosedTab {
    url: String,
    workspace: WorkspaceId,
    back: Vec<String>,
    forward: Vec<String>,
}

/// What a user command can fail with. Logged, not shown.
type CmdResult = Result<(), Box<dyn std::error::Error>>;

/// Where the session is saved, and what was saved last.
struct SessionFile {
    path: PathBuf,
    /// What was saved last: the session JSON plus a fingerprint of the
    /// snapshots (see `save_session`).
    last: RefCell<String>,
    last_saved: Cell<Option<Instant>>,
    /// Seals page state; `None` keeps it in memory only.
    key: Option<rb_vault::Key>,
    /// Page state found in the file that this run cannot decrypt because the
    /// keychain gave no key: written back unchanged, so a keychain that is
    /// locked today does not destroy what was typed.
    carried: RefCell<Option<String>>,
}

impl SessionFile {
    fn page_state_on(&self) -> bool {
        self.key.is_some()
    }
}

thread_local! {
    // Set on the main thread before `initialize`, which is also CEF's UI thread on Linux.
    static CONFIG: RefCell<Option<Config>> = const { RefCell::new(None) };
    /// One shell per window: the main window first, then private ones.
    static APP: RefCell<Vec<Shell>> = const { RefCell::new(Vec::new()) };
    /// UI messages wait here if they arrive while `APP` is borrowed.
    static UI_INBOX: RefCell<VecDeque<(WindowKey, String)>> = const { RefCell::new(VecDeque::new()) };
    /// Windows destroyed while `APP` was borrowed; removed on the next tick.
    static DESTROYED: RefCell<Vec<WindowKey>> = const { RefCell::new(Vec::new()) };
    static NEXT_WINDOW: Cell<WindowKey> = const { Cell::new(0) };
    /// The tick loop is running (it serves every window).
    static TICKING: Cell<bool> = const { Cell::new(false) };
}

fn ask_where_to_save() -> bool {
    settings::get().ask_where_to_save
}

fn set_ask_where_to_save(on: bool) {
    CefEngine::set_ask_where_to_save(on);
    settings::update(|s| s.ask_where_to_save = on);
}

/// Run Ferro, or the CEF subprocess this process was started as. Returns
/// the exit code. `sandbox_info` comes from CEF's sandbox host on Windows
/// (see `lib.rs`); it is null on Linux, where the sandbox is set up by
/// Chromium's zygote.
pub fn run(sandbox_info: *mut std::ffi::c_void) -> i32 {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        eprintln!("ferro: could not parse the command line");
        return 1;
    };

    // The same binary runs CEF's renderer, GPU and utility subprocesses.
    let is_browser_process = cmd_line.has_switch(Some(&CefString::from("type"))) == 0;
    let code = execute_process(Some(args.as_main_args()), None, sandbox_info.cast());
    if !is_browser_process {
        return code;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    // Before Chromium reads the profile.
    write_profile_prefs();
    match crate::profile_prefs::remove_plaintext_history(std::path::Path::new(&profile_dir())) {
        Ok(0) => {}
        Ok(n) => info!(files = n, "removed Chromium's plaintext history"),
        Err(e) => warn!(error = %e, "could not remove Chromium's plaintext history"),
    }

    let config = read_config(&cmd_line);
    CONFIG.with(|c| *c.borrow_mut() = Some(config));

    let settings = Settings {
        // Never run without the Chromium sandbox (study §8.8).
        no_sandbox: 0,
        root_cache_path: CefString::from(profile_dir().as_str()),
        ..Default::default()
    };
    let mut app = RbApp::new();
    if initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        sandbox_info.cast(),
    ) != 1
    {
        // Ferro is already running: the start went to that process, which
        // brings its window forward (on_already_running_app_relaunch).
        if cef::get_exit_code()
            == cef::sys::cef_resultcode_t::CEF_RESULT_CODE_NORMAL_EXIT_PROCESS_NOTIFIED as i32
        {
            info!("handed over to the running Ferro");
            return 0;
        }
        error!("CEF failed to initialize");
        return 1;
    }
    run_message_loop();
    shutdown();
    // Chromium saved its preferences on the way out: take out what names
    // sites (the zoom levels) now rather than at the next start.
    write_profile_prefs();
    0
}

fn write_profile_prefs() {
    if let Err(e) = crate::profile_prefs::write(
        std::path::Path::new(&profile_dir()),
        &rb_engine_cef::downloads::download_dir(),
    ) {
        warn!(error = %e, "could not set privacy preferences");
    }
}

fn switch(cmd_line: &CommandLine, name: &str) -> String {
    CefString::from(&cmd_line.switch_value(Some(&CefString::from(name)))).to_string()
}

fn read_config(cmd_line: &CommandLine) -> Config {
    let home = ui::NEW_TAB_URL.to_owned();
    let urls: Vec<String> = switch(cmd_line, "urls")
        .split(',')
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(String::from)
        .collect();
    let style = match switch(cmd_line, "content-style").as_str() {
        "chrome" => ContentStyle::Chrome,
        _ => ContentStyle::Alloy,
    };
    // Lists given on the command line (tests, benchmarks), or an engine
    // that waits for the fetched ones (`filter_lists`).
    let lists_given = load_filter_lists(&switch(cmd_line, "filter-lists"));
    let from_command_line = lists_given.is_some();
    let privacy = lists_given.unwrap_or_else(|| Arc::new(PrivacyEngine::empty()));
    let scenario = Some(switch(cmd_line, "scenario")).filter(|s| !s.is_empty());
    let session =
        if scenario.is_some() || cmd_line.has_switch(Some(&CefString::from("no-session"))) != 0 {
            None
        } else {
            let custom = switch(cmd_line, "session");
            Some(if custom.is_empty() {
                PathBuf::from(profile_dir()).join("session.json")
            } else {
                PathBuf::from(custom)
            })
        };
    let prefs = settings::init(
        session
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join("settings.json")),
    );
    CefEngine::set_ask_where_to_save(prefs.ask_where_to_save);
    CefEngine::set_window_decorator(crate::brand::decorate);
    // Scenarios measure with the lists they are given, never fetched ones.
    crate::filter_lists::init(
        session
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join("filter-lists")),
        privacy.clone(),
        from_command_line,
        from_command_line || (prefs.ad_blocking && scenario.is_none()),
    );
    let page_state_key = match &session {
        Some(path) if cmd_line.has_switch(Some(&CefString::from("no-page-state"))) == 0 => {
            let keychain = rb_vault::OsKeychain::for_profile(&path.to_string_lossy());
            match keychain.load_or_create() {
                Ok(key) => Some(key),
                Err(e) => {
                    warn!(error = %e, "no key for page state: typed text and tab history stay in memory only");
                    None
                }
            }
        }
        _ => None,
    };
    // History and bookmarks are sealed with the same key, next to the
    // session; without one they stay in memory for this run.
    if let (Some(dir), Some(key)) = (
        session.as_deref().and_then(std::path::Path::parent),
        &page_state_key,
    ) {
        let library = crate::library::Library::load(dir, key.clone());
        crate::library::with(|l| *l = library);
    }
    let scenario_out = Some(switch(cmd_line, "scenario-out"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "scenario-report.md".into());
    // The command line overrides the Settings page, for testing.
    let mut policy = prefs.sleep_after.apply(&Policy::default());
    let number = |name: &str| switch(cmd_line, name).parse::<u64>().ok();
    if let Some(secs) = number("freeze-after") {
        policy.freeze_after = Millis::from_secs(secs);
    }
    if let Some(secs) = number("discard-after") {
        policy.discard_after = Millis::from_secs(secs);
    }
    if let Some(n) = number("keep-warm") {
        policy.keep_warm = usize::try_from(n).unwrap_or(usize::MAX);
    }
    Config {
        urls,
        session,
        page_state_key,
        home,
        style,
        privacy: Some(privacy),
        scenario,
        scenario_out,
        policy,
    }
}

/// `--filter-lists=easylist.txt:easyprivacy.txt` (see scripts/fetch-filter-lists.sh).
fn load_filter_lists(paths: &str) -> Option<Arc<PrivacyEngine>> {
    if paths.is_empty() {
        return None;
    }
    let mut texts = Vec::new();
    for path in paths.split(':') {
        match std::fs::read_to_string(path) {
            Ok(t) => texts.push(t),
            Err(e) => warn!(path, error = %e, "could not read filter list"),
        }
    }
    let started = Instant::now();
    let engine = PrivacyEngine::from_lists(texts.iter().map(String::as_str));
    info!(lists = texts.len(), elapsed = ?started.elapsed(), "shields on");
    Some(Arc::new(engine))
}

/// Where Ferro keeps its profile: `$XDG_DATA_HOME/ferro` (by default
/// `~/.local/share/ferro`) on Linux, `%LOCALAPPDATA%\Ferro\User Data` on
/// Windows, as Chrome does (local, not roaming: caches do not belong on a
/// roaming profile).
fn profile_dir() -> String {
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
        format!("{base}\\Ferro\\User Data")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let base = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| {
            format!(
                "{}/.local/share",
                std::env::var("HOME").unwrap_or_else(|_| ".".into())
            )
        });
        format!("{base}/ferro")
    }
}

/// `data:` URL for the static sidebar: percent-encode everything but unreserved characters.
fn data_url(html: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in html.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Shell {
    fn now(&self) -> Millis {
        Millis(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    /// Take the engine's events; a normal window's visits go to the history.
    fn pump(&mut self) {
        let pages = self.browser.pump_events(self.now());
        if !self.private && !pages.is_empty() && self.scenario.is_none() {
            crate::library::with(|l| l.record(&pages));
        }
    }

    /// Save the session if it changed: at most every `SESSION_SAVE_INTERVAL`,
    /// or right away with `now`. Takes `&self` so `can_close` can call it.
    /// Keep where this window is for the next one (not a private window's).
    fn remember_placement(&self) {
        if !self.private {
            remember_placement(self.key, &self.window);
        }
    }

    fn save_session(&self, now: bool) {
        crate::library::with(|l| l.save_history(now));
        let Some(file) = &self.session else { return };
        let tabs = self.browser.tabs();
        let mut session = rb_session::capture(tabs, self.workspace);
        let mut json = serde_json::to_string(&session).unwrap_or_default();
        // Snapshots change without the session changing (a discard). A new
        // snapshot is a new allocation, so its address and length tell it
        // apart without hashing megabytes every tick. Histories change only
        // with a URL, which the JSON already shows.
        if file.page_state_on() {
            for t in tabs.tabs() {
                if let Some(snap) = &t.snapshot {
                    use std::fmt::Write as _;
                    let _ = write!(
                        json,
                        "|{}:{:p}:{}",
                        t.id,
                        snap.data.as_ptr(),
                        snap.data.len()
                    );
                }
            }
        }
        if *file.last.borrow() == json {
            return;
        }
        if !now
            && file
                .last_saved
                .get()
                .is_some_and(|t| t.elapsed() < SESSION_SAVE_INTERVAL)
        {
            return; // Still changed on the next tick, so saved then.
        }
        session.page_state = match &file.key {
            Some(key) => {
                let engine = self.browser.engine();
                let state = rb_session::page_state::capture(tabs, |id| engine.export_history(id));
                (!state.pages.is_empty()).then(|| rb_session::page_state::seal(&state, key))
            }
            None => file.carried.borrow().clone(),
        };
        match rb_session::save(&file.path, &session) {
            Ok(()) => {
                debug!(
                    tabs = session.tab_count(),
                    page_state = session.page_state.is_some(),
                    "session saved"
                );
                *file.last.borrow_mut() = json;
                file.last_saved.set(Some(Instant::now()));
            }
            Err(e) => warn!(path = %file.path.display(), error = %e, "could not save the session"),
        }
    }

    /// At quit, snapshot every open tab so the saved session keeps what was
    /// typed (ADR 0009). Called each tick once a close is asked for; true
    /// when the window may close.
    fn quit_snapshots_done(&mut self) -> bool {
        if !self
            .session
            .as_ref()
            .is_some_and(SessionFile::page_state_on)
        {
            return true;
        }
        match self.quit_deadline {
            None => {
                let started = self.browser.engine_mut().snapshot_open_tabs();
                info!(tabs = started, "saving open tabs before closing");
                self.quit_deadline = Some(Instant::now() + QUIT_SNAPSHOT_LIMIT);
                started == 0 && self.browser.engine().snapshots_pending() == 0
            }
            Some(deadline) => {
                self.pump();
                let pending = self.browser.engine().snapshots_pending();
                if pending > 0 && Instant::now() >= deadline {
                    warn!(pending, "closing without the last snapshots");
                }
                pending == 0 || Instant::now() >= deadline
            }
        }
    }

    /// Restore the saved session, if any. Returns the tab to show.
    fn restore_session(&mut self) -> Option<rb_core::TabId> {
        let file = self.session.as_ref()?;
        let path = file.path.clone();
        match rb_session::load(&path) {
            Ok(Some(session)) if session.tab_count() > 0 => {
                let page = match (&session.page_state, &file.key) {
                    (Some(blob), Some(key)) => match rb_session::page_state::open(blob, key) {
                        Ok(page) => Some(page),
                        Err(e) => {
                            // A different key (the keychain was reset) can never
                            // open it; it is dropped at the next save.
                            warn!(error = %e, "saved page state could not be opened; not restored");
                            None
                        }
                    },
                    (Some(blob), None) => {
                        *file.carried.borrow_mut() = Some(blob.clone());
                        None
                    }
                    (None, _) => None,
                };
                let restored = rb_session::restore(&session, page.as_ref(), self.now());
                *self.browser.tabs_mut() = restored.store;
                self.workspace = restored.current;
                let engine = self.browser.engine_mut();
                for (tab, (back, forward)) in restored.histories {
                    engine.import_history(tab, back, forward);
                }
                info!(
                    tabs = session.tab_count(),
                    pages = page.as_ref().map_or(0, |p| p.pages.len()),
                    path = %path.display(),
                    "session restored"
                );
                restored.active.or_else(|| {
                    self.browser
                        .tabs()
                        .tabs_in(self.workspace)
                        .ok()?
                        .next()
                        .map(|t| t.id)
                })
            }
            Ok(_) => None,
            Err(rb_session::SessionError::TooNew(v)) => {
                // Never overwrite what a newer version saved.
                warn!(
                    format = v,
                    "session saved by a newer Ferro; not restoring or saving it"
                );
                self.session = None;
                None
            }
            Err(e) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                match rb_session::quarantine(&path, stamp) {
                    Ok(moved) => {
                        warn!(error = %e, moved_to = %moved.display(), "session damaged; starting fresh")
                    }
                    Err(e2) => {
                        warn!(error = %e, error2 = %e2, "session damaged and could not be moved; not saving");
                        self.session = None;
                    }
                }
                None
            }
        }
    }

    /// What the command bar knows, with the bookmarks and history pages
    /// matching `q` (no history in a private window).
    fn palette_context(&self, q: &str) -> palette::Context {
        let tabs = self.browser.tabs();
        let active = self.active();
        let active_tab = active.and_then(|id| tabs.tab(id).ok());
        let active_url = active_tab.map_or("", |t| t.url.as_str());
        let active_web = rb_core::url::is_web(active_url);
        let query = rb_session::search::Query::new(q);
        let pages = if query.is_empty() {
            Vec::new()
        } else {
            crate::library::with(|l| {
                let page = |bookmark, title: &str, url: &str| palette::PalettePage {
                    bookmark,
                    title: title.to_owned(),
                    url: url.to_owned(),
                };
                let mut pages: Vec<_> = l
                    .bookmarks
                    .search(&query, 3)
                    .into_iter()
                    .map(|b| page(true, &b.title, &b.url))
                    .collect();
                if !self.private {
                    let now = crate::library::now_secs();
                    pages.extend(
                        l.history
                            .suggest(&query, now, 4)
                            .into_iter()
                            .map(|e| page(false, &e.title, &e.url)),
                    );
                }
                pages
            })
        };
        let (can_back, can_forward) =
            active.map_or((false, false), |id| self.browser.engine().history_state(id));
        palette::Context {
            tabs: tabs
                .tabs_in(self.workspace)
                .map(|it| {
                    it.map(|t| palette::PaletteTab {
                        id: t.id.0,
                        title: if t.title == t.url {
                            String::new()
                        } else {
                            t.title.clone()
                        },
                        url: t.url.clone(),
                        state: ui::state_name(t.state),
                    })
                    .collect()
                })
                .unwrap_or_default(),
            other_workspaces: tabs
                .workspaces()
                .filter(|w| w.id != self.workspace)
                .map(|w| (w.id.0, w.name.clone()))
                .collect(),
            active: active.map(|id| id.0),
            can_back,
            can_forward,
            active_pinned: active_tab.is_some_and(|t| t.pinned),
            active_keep_awake: active_tab.is_some_and(|t| t.signals.keep_awake),
            devtools_open: active_tab.is_some_and(|t| t.signals.devtools_attached),
            active_web,
            active_bookmarked: active_web && crate::library::with(|l| l.is_bookmarked(active_url)),
            zoomed: self
                .page_active()
                .is_some_and(|id| self.browser.engine().zoom_percent(id) != 100),
            can_reopen: !self.closed_tabs.is_empty(),
            pages,
        }
    }

    fn run_in_palette(&self, code: &str) {
        if let Some(p) = &self.palette {
            p.page.run(code);
        }
    }

    /// The page moved or changed size: move what sits on it.
    fn place_overlays(&self) {
        self.place_corners();
        self.place_palette();
        let page = self.page_rect();
        if let Some(p) = &self.downloads_page {
            p.page.overlay.set_bounds(Some(&page));
        }
        if let Some(p) = &self.library_page {
            p.page.overlay.set_bounds(Some(&page));
        }
        if let Some(p) = &self.settings_page {
            p.page.overlay.set_bounds(Some(&page));
        }
        if let Some(p) = &self.new_tab_page {
            p.page.overlay.set_bounds(Some(&page));
        }
        if let Some(p) = &self.find_bar {
            p.page.overlay.set_bounds(Some(&self.find_rect()));
        }
    }

    /// Where the find bar goes: the page's top right corner.
    fn find_rect(&self) -> Rect {
        let page = self.page_rect();
        let width = FIND_WIDTH.min(page.width - 2 * FIND_MARGIN).max(200);
        Rect {
            x: page.x + page.width - width - FIND_MARGIN,
            y: page.y,
            width,
            height: FIND_HEIGHT,
        }
    }

    /// A tab whose page can be searched, zoomed or printed: the active one,
    /// loaded, and not a new tab.
    fn page_active(&self) -> Option<rb_core::TabId> {
        self.loaded_active().filter(|id| {
            self.browser
                .tabs()
                .tab(*id)
                .is_ok_and(|t| !ui::is_new_tab(&t.url))
        })
    }

    /// Open the find bar on the active page, with the last search selected
    /// and searched again. Already open: select its text.
    fn open_find(&mut self) -> CmdResult {
        let Some(tab) = self.page_active() else {
            return Ok(());
        };
        let bounds = self.find_rect();
        let private = self.private;
        let Some(p) = self.find_bar.as_mut().filter(|p| p.page.view.is_some()) else {
            return Ok(());
        };
        p.page.show(&bounds);
        p.tab = Some(tab);
        p.shown = None;
        let state = ui::UiFindBar {
            private,
            q: p.q.clone(),
        };
        // The text is shown in an input's value.
        let json = serde_json::to_string(&state).unwrap_or_default();
        p.page.run(&format!("window.rb && rb.open({json});"));
        Ok(self.browser.engine().find(tab, &p.q, true, false)?)
    }

    /// The find bar's text changed.
    fn find_query(&mut self, q: String) -> CmdResult {
        let Some(p) = self.find_bar.as_mut() else {
            return Ok(());
        };
        p.q = q;
        p.shown = None;
        let Some(tab) = p.tab else {
            return Ok(());
        };
        Ok(self.browser.engine().find(tab, &p.q, true, false)?)
    }

    /// The next or previous match (F3, Enter). With the bar closed, open it.
    fn find_step(&mut self, forward: bool) -> CmdResult {
        match &self.find_bar {
            Some(p) if p.page.open => match p.tab {
                Some(tab) => Ok(self.browser.engine().find(tab, &p.q, forward, true)?),
                None => Ok(()),
            },
            _ => self.open_find(),
        }
    }

    /// Close the find bar, keeping the selected match selected.
    fn close_find(&mut self, refocus: bool) {
        let Some(p) = self.find_bar.as_mut() else {
            return;
        };
        let tab = p.tab.take();
        if !p.page.hide() {
            return;
        }
        if let Some(tab) = tab {
            self.browser.engine().stop_finding(tab);
        }
        if refocus {
            self.focus_active();
        }
    }

    /// Close the find bar when its tab is no longer on screen, and show it
    /// the latest match count.
    fn sync_find_bar(&mut self) {
        let active = self.page_active();
        let Some(p) = self.find_bar.as_mut() else {
            return;
        };
        if !p.page.open {
            return;
        }
        if p.tab != active {
            self.close_find(false);
            return;
        }
        let found = p.tab.and_then(|t| self.browser.engine().find_result(t));
        if let Some(r) = found.filter(|r| p.shown != Some(*r)) {
            p.shown = Some(r);
            let json = serde_json::to_string(&r).unwrap_or_default();
            p.page.run(&format!("window.rb && rb.result({json});"));
        }
    }

    /// Close a tab, remembering it for Ctrl+Shift+T.
    fn close_tab(&mut self, id: rb_core::TabId, now: Millis) -> CmdResult {
        let t = self.browser.tabs().tab(id)?;
        if !ui::is_new_tab(&t.url) {
            let (back, forward) = self.browser.engine().export_history(id).unwrap_or_default();
            self.closed_tabs.push(ClosedTab {
                url: t.url.clone(),
                workspace: t.workspace,
                back,
                forward,
            });
            if self.closed_tabs.len() > CLOSED_TABS_KEPT {
                self.closed_tabs.remove(0);
            }
        }
        let ws = t.workspace;
        self.browser.close(id, now)?;
        // The shown workspace never sits empty: a new tab takes the last
        // one's place, as the workspace switch does.
        if ws == self.workspace && self.browser.tabs().workspace(ws)?.order.is_empty() {
            let home = self.home.clone();
            self.open_tab(ws, &home)?;
        }
        Ok(())
    }

    /// Reopen the last closed tab, with its back and forward history, in
    /// its workspace if that still exists.
    fn reopen_tab(&mut self) -> CmdResult {
        let Some(closed) = self.closed_tabs.pop() else {
            return Ok(());
        };
        let exists = self
            .browser
            .tabs()
            .workspaces()
            .any(|w| w.id == closed.workspace);
        let ws = if exists {
            closed.workspace
        } else {
            self.workspace
        };
        if ws != self.workspace {
            self.switch_workspace(ws)?;
        }
        let now = self.now();
        let id = self.browser.open(ws, &closed.url, now)?;
        self.browser
            .engine_mut()
            .import_history(id, closed.back, closed.forward);
        Ok(self.browser.activate(id, now)?)
    }

    /// Move the corner masks onto the page card's corners.
    fn place_corners(&self) {
        place_card_corners(&self.corners, Some(self.page_rect()));
    }

    /// Where the command bar goes: centred over the page, near its top.
    fn palette_rect(&self, height: i32) -> Rect {
        let page = self.page_rect();
        let width = PALETTE_WIDTH.min(page.width - 32).max(240);
        let y = page.y + PALETTE_TOP;
        Rect {
            x: page.x + (page.width - width) / 2,
            y,
            width,
            height: height.clamp(56, (page.y + page.height - y - 16).max(56)),
        }
    }

    /// The tab content, in window coordinates.
    fn page_rect(&self) -> Rect {
        self.screen_to_window(self.browser.engine().content_rect_in_screen())
    }

    /// A screen rectangle in the window's coordinates (those of overlays),
    /// which start at its client area: on Windows the window's own screen
    /// bounds (and conversions from screen points) include the title bar
    /// and frame, which put overlays that far down and right.
    fn screen_to_window(&self, r: Rect) -> Rect {
        let client = self.window.client_area_bounds_in_screen();
        Rect {
            x: r.x - client.x,
            y: r.y - client.y,
            ..r
        }
    }

    fn place_palette(&self) {
        let Some(p) = &self.palette else { return };
        p.page
            .overlay
            .set_bounds(Some(&self.palette_rect(p.height)));
    }

    /// Paint the page behind the command bar's rounded corners. A windowed
    /// CEF view cannot be transparent, so the bar shows a screenshot of the
    /// part of the page it covers. It is only open briefly, so the frozen
    /// corners go unnoticed. The image stays in memory, in our own UI page.
    fn poll_backdrop(&mut self) {
        let Some(id) = self.palette.as_ref().and_then(|p| p.backdrop) else {
            return;
        };
        let Some(result) = self.browser.engine_mut().take_screenshot(id) else {
            return;
        };
        if let Some(p) = self.palette.as_mut() {
            p.backdrop = None;
        }
        match result {
            Ok(jpeg) => {
                let page = self.page_rect();
                let bar = self.palette_rect(0);
                self.run_in_palette(&format!(
                    "rb.backdrop('data:image/jpeg;base64,{jpeg}', {}, {}, {}, {})",
                    bar.x - page.x,
                    bar.y - page.y,
                    page.width,
                    page.height
                ));
            }
            Err(e) => debug!(error = %e, "no backdrop for the command bar"),
        }
    }

    fn toggle_palette(&mut self) {
        match self.palette.as_ref().map(|p| p.page.open) {
            Some(true) => self.close_palette(true),
            Some(false) => self.open_palette(),
            None => {}
        }
    }

    fn open_palette(&mut self) {
        let Some(height) = self.palette.as_ref().map(|p| p.height) else {
            return;
        };
        let bounds = self.palette_rect(height);
        if let Some(p) = self.palette.as_mut() {
            p.page.show(&bounds);
        }
        if self.private {
            self.run_in_palette("document.body.classList.add('private')");
        }
        self.run_in_palette("rb.open()");
        if let Some(tab) = self.loaded_active() {
            match self.browser.engine_mut().capture_screenshot(tab) {
                Ok(id) => {
                    if let Some(p) = self.palette.as_mut() {
                        p.backdrop = Some(id);
                    }
                }
                Err(e) => debug!(error = %e, "could not capture the page for the command bar"),
            }
        }
    }

    fn close_palette(&mut self, refocus: bool) {
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        if !p.page.hide() {
            return;
        }
        if let Some(id) = p.backdrop.take() {
            self.browser.engine_mut().forget_reply(id);
        }
        if refocus {
            self.focus_active();
        }
    }

    /// The active tab, if its page is loaded.
    fn loaded_active(&self) -> Option<rb_core::TabId> {
        self.active().filter(|id| {
            self.browser
                .tabs()
                .tab(*id)
                .is_ok_and(|t| t.state.is_loaded())
        })
    }

    /// Give keyboard focus back to the page.
    fn focus_active(&mut self) {
        if let Some(tab) = self.loaded_active() {
            let _ = self
                .browser
                .engine_mut()
                .execute(Command::SetVisible { tab, visible: true });
        }
        // A blank tab's keyboard goes to the new-tab page over it, and a
        // searched page's to its find bar.
        let new_tab = self.new_tab_page.as_ref().map(|p| &p.page);
        let find = self
            .find_bar
            .as_ref()
            .filter(|f| f.tab.is_some() && f.tab == self.active())
            .map(|f| &f.page);
        let over = new_tab.filter(|p| p.open).or(find.filter(|p| p.open));
        if let Some(view) = over.and_then(|p| p.view.as_ref()) {
            View::from(view).request_focus();
        }
    }

    fn palette_query(&self, q: &str) {
        let items = palette::results(q, &self.palette_context(q));
        let code = format!(
            "rb.results({}, {})",
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(q).unwrap_or_else(|_| "\"\"".into())
        );
        self.run_in_palette(&code);
    }

    fn palette_run(&mut self, id: &str, q: &str) -> CmdResult {
        let Some(action) = palette::resolve(id, q, &self.palette_context(q)) else {
            return Err(format!("stale command bar entry {id}").into());
        };
        self.close_palette(false);
        let result = self.palette_action(action);
        self.focus_active();
        result
    }

    fn palette_action(&mut self, action: Action) -> CmdResult {
        let now = self.now();
        let cmd = match action {
            Action::Activate(id) => return Ok(self.browser.activate(rb_core::TabId(id), now)?),
            Action::Workspace(id) => return self.switch_workspace(WorkspaceId(id)),
            Action::Open(url) => return self.open_tab(self.workspace, &url),
            Action::Command(cmd) => cmd,
        };
        let shortcut = match cmd {
            Cmd::NewTab => Shortcut::NewTab,
            Cmd::CloseTab => Shortcut::CloseTab,
            Cmd::Reload => Shortcut::Reload,
            Cmd::SleepOthers => Shortcut::SleepOthers,
            Cmd::DevTools => Shortcut::DevTools,
            Cmd::NewPrivateWindow => Shortcut::NewPrivateWindow,
            Cmd::Downloads => Shortcut::Downloads,
            Cmd::History => Shortcut::History,
            Cmd::Bookmarks => Shortcut::Bookmarks,
            Cmd::Settings => Shortcut::Settings,
            Cmd::ToggleBookmark => Shortcut::Bookmark,
            Cmd::Back => Shortcut::Back,
            Cmd::Forward => Shortcut::Forward,
            Cmd::Find => Shortcut::Find,
            Cmd::ZoomIn => Shortcut::Zoom(Zoom::In),
            Cmd::ZoomOut => Shortcut::Zoom(Zoom::Out),
            Cmd::ZoomReset => Shortcut::Zoom(Zoom::Reset),
            Cmd::ReopenTab => Shortcut::ReopenTab,
            Cmd::Print => Shortcut::Print,
            Cmd::NewWorkspace => return self.new_workspace(),
            Cmd::TogglePin | Cmd::ToggleKeepAwake | Cmd::NewGroup | Cmd::ForgetPermissions => {
                return match self.active() {
                    Some(tab) => self.tab_command(cmd, tab, now),
                    None => Ok(()),
                };
            }
        };
        self.shortcut(shortcut)
    }

    /// A command bar command on the active tab.
    fn tab_command(&mut self, cmd: Cmd, tab: rb_core::TabId, now: Millis) -> CmdResult {
        let t = self.browser.tabs().tab(tab)?;
        match cmd {
            Cmd::TogglePin => {
                let pin = !t.pinned;
                self.browser.tabs_mut().set_pinned(tab, pin)?;
            }
            Cmd::ToggleKeepAwake => {
                let on = !t.signals.keep_awake;
                self.browser.set_keep_awake(tab, on, now)?;
            }
            Cmd::NewGroup => self.new_group(tab)?,
            Cmd::ForgetPermissions => {
                let host = rb_core::url::host(&t.url).to_owned();
                let n = self.browser.engine().forget_permissions(&host);
                info!(decisions = n, "forgot site permissions");
            }
            _ => {}
        }
        Ok(())
    }

    fn active(&self) -> Option<rb_core::TabId> {
        self.browser.tabs().workspace(self.workspace).ok()?.active
    }

    /// Bring the window title, the sidebar and the downloads page up to date.
    fn refresh(&mut self) {
        self.update_title();
        let live = self.browser.engine().downloads();
        self.sync_downloads(&live);
        self.push_ui(&live);
        self.push_downloads_page();
        self.push_library_page();
        self.follow_settings();
        self.push_settings_page();
        self.sync_new_tab_page();
        self.sync_find_bar();
        self.sync_icons();
        self.sync_fullscreen();
        self.http_fallback();
    }

    /// A typed host Ferro sent to https that fails there (no https server,
    /// or a certificate error) is tried over http, as Chrome does; the
    /// toolbar then shows it is not secure. Once the https page loads, the
    /// host stays on https: a later failure is not downgraded.
    fn http_fallback(&mut self) {
        let mut retry = Vec::new();
        self.upgraded.retain(|&tab, (url, started)| {
            if self
                .browser
                .failed_url(tab)
                .is_some_and(|f| ui::same_address(f, url))
            {
                retry.push((tab, url.replacen("https://", "http://", 1)));
                return false;
            }
            if self.browser.is_loading(tab) {
                *started = true;
                return true;
            }
            !*started && self.browser.tabs().tab(tab).is_ok()
        });
        for (tab, url) in retry {
            info!("https failed for a typed address: trying http");
            if let Err(e) = self
                .browser
                .engine_mut()
                .execute(Command::Navigate { tab, url })
            {
                warn!("http fallback failed: {e}");
            }
        }
    }

    /// Fill the screen with a page that went fullscreen (a video), while it
    /// is the tab shown; a page left behind by a tab switch leaves it.
    fn sync_fullscreen(&mut self) {
        let page = self.browser.engine().fullscreen_tab();
        if let Some(tab) = page.filter(|t| Some(*t) != self.active()) {
            self.browser.engine().exit_fullscreen(tab);
        }
        let want = page.is_some() && page == self.active();
        if want == self.fullscreen {
            return;
        }
        self.fullscreen = want;
        let shown = i32::from(!want);
        View::from(&self.ui).set_visible(shown);
        View::from(&self.toolbar_slot).set_visible(shown);
        for corner in &self.corners {
            corner.set_visible(shown);
        }
        lay_out_body(&self.body, &self.content, if want { 0 } else { CARD_GAP });
        self.window.set_fullscreen(i32::from(want));
        self.window.layout();
        info!(fullscreen = want, "page fullscreen");
    }

    /// A site's icon: the library's, or this private window's.
    fn icon(&self, site: &str) -> Option<String> {
        crate::library::with(|l| l.icon(site).map(str::to_owned))
            .or_else(|| self.site_icons.private.get(site).map(str::to_owned))
    }

    /// Keep the icons that arrived, fetch those pages declared that are
    /// missing or old, and send the pages the ones they wait for.
    fn sync_icons(&mut self) {
        use rb_session::icons::site_key;
        let engine = self.browser.engine();
        let mut added = false;
        for icon in engine.take_icons() {
            let site = site_key(&icon.page_url);
            if self.private {
                added |= self
                    .site_icons
                    .private
                    .set(&site, &icon.png, crate::library::now_secs());
            } else {
                crate::library::with(|l| l.set_icon(&site, &icon.png));
            }
        }
        let mut declared_now = engine.take_icon_urls();
        let revision = crate::library::with(|l| l.icons_revision());
        if revision.1 != self.site_icons.seen.1 {
            // Icons were removed (Clear data): fetch open pages' again.
            self.site_icons.tried.clear();
            let open = self.site_icons.declared.values().cloned();
            declared_now.splice(0..0, open);
        }
        for declared in declared_now {
            if self.browser.tabs().tab(declared.tab).is_err() {
                self.site_icons.declared.remove(&declared.tab);
                continue;
            }
            self.site_icons
                .declared
                .insert(declared.tab, declared.clone());
            let site = site_key(&declared.page_url);
            let needed = if self.private {
                self.icon(&site).is_none()
            } else {
                crate::library::with(|l| l.needs_icon(&site))
            };
            if needed && self.site_icons.tried.insert(site) {
                debug!(tab = %declared.tab, "fetching a site icon");
                if let Err(e) = engine.fetch_icon(&declared) {
                    debug!(error = %e, "could not fetch a site icon");
                }
            }
        }
        let icons = &mut self.site_icons;
        if revision.1 != icons.seen.1 {
            // Icons were removed: pages forget theirs and ask again.
            icons.wanted.clear();
            self.run_in_site_pages("rb.icons(null)");
        } else if revision != self.site_icons.seen || added {
            let wanted = std::mem::take(&mut self.site_icons.wanted);
            self.send_icons(wanted);
        }
        self.site_icons.seen = revision;
    }

    /// Send the pages the icons there are for `sites`, and remember the
    /// rest for when they arrive.
    fn send_icons(&mut self, sites: impl IntoIterator<Item = String>) {
        let mut found = HashMap::new();
        for site in sites {
            match self.icon(&site) {
                Some(icon) => {
                    found.insert(site, icon);
                }
                None => {
                    self.site_icons.wanted.insert(site);
                }
            }
        }
        if !found.is_empty() {
            let json = serde_json::to_string(&found).unwrap_or_default();
            self.run_in_site_pages(&format!("rb.icons({json})"));
        }
    }

    /// Run script in the pages that show sites (they define `rb.icons`).
    fn run_in_site_pages(&self, code: &str) {
        let code = format!("window.rb && rb.icons && {code};");
        run_js(Some(&self.ui), &code);
        for page in [
            self.palette.as_ref().map(|p| &p.page),
            self.library_page.as_ref().map(|p| &p.page),
            self.new_tab_page.as_ref().map(|p| &p.page),
        ]
        .into_iter()
        .flatten()
        {
            page.run(&code);
        }
    }

    /// Show the new-tab page while the active tab is blank, and send it
    /// what changed.
    fn sync_new_tab_page(&mut self) {
        let blank = self
            .active()
            .and_then(|id| self.browser.tabs().tab(id).ok())
            .filter(|t| ui::is_new_tab(&t.url))
            .map(|t| t.id);
        let bounds = self.page_rect();
        let Some(p) = self.new_tab_page.as_mut() else {
            return;
        };
        if p.page.view.is_none() {
            return;
        }
        if blank.is_none() {
            // Cleared on the way out, so the next Ctrl+T finds it empty and
            // keeps whatever is typed before it shows.
            if p.page.hide() {
                p.page.run("rb.reset()");
            }
            p.tab = None;
            return;
        }
        // Opened, or moved to another blank tab: start afresh, with the keyboard.
        let opened = !p.page.open || p.tab != blank;
        if opened {
            if p.page.open {
                p.page.run("rb.reset()");
            }
            p.page.show(&bounds);
            p.tab = blank;
        }
        let engine = settings::get().search_engine;
        let version = (crate::library::with(|l| l.revision()), engine);
        if p.shown != Some(version) {
            let (top, bookmarks) =
                crate::library::with(|l| l.new_tab_page(self.private, crate::library::now_secs()));
            let state = ui::UiNewTabPage {
                private: self.private,
                engine: engine.name(),
                top,
                bookmarks,
            };
            let json = serde_json::to_string(&state).unwrap_or_default();
            // Titles and addresses are rendered as text.
            p.page.run(&format!("window.rb && rb.render({json});"));
            p.shown = Some(version);
        }
        if opened {
            p.page.run("rb.open()");
        }
    }

    /// Fold the engine's downloads into the history, and save it when one
    /// finishes.
    fn sync_downloads(&mut self, live: &[rb_engine_cef::Download]) {
        let page_open = self.downloads_page.as_ref().is_some_and(|p| p.page.open);
        self.downloads.sync(live, page_open);
        self.downloads.save_if_dirty();
        if self.close_warning.get().is_some() {
            let running = self.browser.engine().running_downloads();
            self.close_warning.set((running > 0).then_some(running));
        }
    }

    /// Send the history to the downloads page if it is open and changed.
    /// Building it looks up every finished file, so not on every tick.
    fn push_downloads_page(&mut self) {
        let Some(p) = &self.downloads_page else {
            return;
        };
        let version = (self.downloads.revision(), ask_where_to_save());
        if !p.page.open || p.shown == Some(version) {
            return;
        }
        let state = ui::UiDownloadsPage {
            private: self.private,
            items: self.downloads.page(),
            saved: self.downloads.saved(),
            ask_where: version.1,
        };
        let json = serde_json::to_string(&state).unwrap_or_default();
        // JSON is a valid JS expression; names are rendered as text.
        p.page.run(&format!("window.rb && rb.render({json});"));
        if let Some(p) = self.downloads_page.as_mut() {
            p.shown = Some(version);
        }
    }

    fn toggle_downloads_page(&mut self) {
        match self.downloads_page.as_ref().map(|p| p.page.open) {
            Some(true) => self.close_downloads_page(),
            Some(false) => self.open_downloads_page(),
            None => {}
        }
    }

    fn open_downloads_page(&mut self) {
        self.close_palette(false);
        self.close_library_page(false);
        self.close_settings_page(false);
        let bounds = self.page_rect();
        let Some(p) = self.downloads_page.as_mut() else {
            return;
        };
        p.page.show(&bounds);
        // Files may have been deleted since it was last open.
        p.shown = None;
        self.downloads.unseen = false;
        self.push_downloads_page();
        if let Some(p) = &self.downloads_page {
            p.page.run("rb.open()");
        }
    }

    fn close_downloads_page(&mut self) {
        if self.downloads_page.as_mut().is_some_and(|p| p.page.hide()) {
            self.focus_active();
        }
    }

    /// Send the library page its state if it is open and something it
    /// shows changed.
    fn push_library_page(&mut self) {
        let Some(p) = &self.library_page else {
            return;
        };
        let version = (crate::library::with(|l| l.revision()), p.view, p.q.clone());
        if !p.page.open || p.shown.as_ref() == Some(&version) {
            return;
        }
        let state = crate::library::with(|l| l.page(p.view, &p.q, self.private));
        let json = serde_json::to_string(&state).unwrap_or_default();
        // Titles and URLs are rendered as text.
        p.page.run(&format!("window.rb && rb.render({json});"));
        if let Some(p) = self.library_page.as_mut() {
            p.shown = Some(version);
        }
    }

    /// Open the library at `view`; close it if it is already open there.
    fn toggle_library_page(&mut self, view: ui::LibraryView) {
        match self.library_page.as_ref().map(|p| (p.page.open, p.view)) {
            Some((true, v)) if v == view => self.close_library_page(true),
            Some(_) => self.open_library_page(view),
            None => {}
        }
    }

    fn open_library_page(&mut self, view: ui::LibraryView) {
        self.close_palette(false);
        if self.downloads_page.as_mut().is_some_and(|p| p.page.hide()) {
            debug!("downloads page closed for the library");
        }
        self.close_settings_page(false);
        let bounds = self.page_rect();
        let Some(p) = self.library_page.as_mut() else {
            return;
        };
        let was_open = p.page.open;
        if p.view != view || !was_open {
            p.q.clear();
        }
        p.view = view;
        p.page.show(&bounds);
        self.push_library_page();
        if let Some(p) = &self.library_page {
            p.page.run("rb.open()");
        }
    }

    fn close_library_page(&mut self, refocus: bool) {
        if self.library_page.as_mut().is_some_and(|p| p.page.hide()) && refocus {
            self.focus_active();
        }
    }

    /// Follow a sleep timing chosen in Settings (here or in another window).
    /// Until it changes, the policy keeps any command-line override.
    fn follow_settings(&mut self) {
        let wanted = settings::get().sleep_after;
        if wanted != self.sleep_after {
            let policy = wanted.apply(self.browser.policy());
            self.browser.set_policy(policy);
            self.sleep_after = wanted;
            info!(?wanted, "tab sleep timing changed");
        }
    }

    /// Send the Settings page its state if it is open and changed.
    fn push_settings_page(&mut self) {
        let Some(p) = &self.settings_page else {
            return;
        };
        if !p.page.open {
            return;
        }
        let prefs = settings::get();
        let state = ui::UiSettingsPage {
            private: self.private,
            search_engine: prefs.search_engine,
            engines: ui::UiChoice::list(&settings::SearchEngine::ALL, settings::SearchEngine::name),
            sleep_after: prefs.sleep_after,
            sleep_choices: ui::UiChoice::list(
                &settings::SleepAfter::ALL,
                settings::SleepAfter::name,
            ),
            ask_where: prefs.ask_where_to_save,
            saved: crate::library::with(|l| l.saved()),
            ad_blocking: prefs.ad_blocking,
            lists: crate::filter_lists::status(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            chromium: format!(
                "{}.{}.{}.{}",
                sys::CHROME_VERSION_MAJOR,
                sys::CHROME_VERSION_MINOR,
                sys::CHROME_VERSION_BUILD,
                sys::CHROME_VERSION_PATCH
            ),
        };
        let json = serde_json::to_string(&state).unwrap_or_default();
        if p.shown.as_ref() == Some(&json) {
            return;
        }
        p.page.run(&format!("window.rb && rb.render({json});"));
        if let Some(p) = self.settings_page.as_mut() {
            p.shown = Some(json);
        }
    }

    fn toggle_settings_page(&mut self) {
        match self.settings_page.as_ref().map(|p| p.page.open) {
            Some(true) => self.close_settings_page(true),
            Some(false) => self.open_settings_page(),
            None => {}
        }
    }

    fn open_settings_page(&mut self) {
        self.close_palette(false);
        self.close_library_page(false);
        if self.downloads_page.as_mut().is_some_and(|p| p.page.hide()) {
            debug!("downloads page closed for settings");
        }
        let bounds = self.page_rect();
        let Some(p) = self.settings_page.as_mut() else {
            return;
        };
        p.page.show(&bounds);
        p.shown = None;
        self.push_settings_page();
        if let Some(p) = &self.settings_page {
            p.page.run("rb.open()");
        }
    }

    fn close_settings_page(&mut self, refocus: bool) {
        if self.settings_page.as_mut().is_some_and(|p| p.page.hide()) && refocus {
            self.focus_active();
        }
    }

    /// Clear what the Settings page ticked, in this window's profile.
    fn clear_data(&mut self, history: bool, downloads: bool, cookies: bool, cache: bool) {
        if history && !self.private {
            crate::library::with(Library::clear_history);
        }
        if downloads {
            for cef in self.downloads.clear() {
                self.browser.engine().remove_download(cef);
            }
            self.downloads.save_if_dirty();
        }
        if (cookies || cache) && !self.browser.engine().clear_site_data(cookies, cache) {
            warn!("could not clear cookies or the cache");
        }
        info!(history, downloads, cookies, cache, "browsing data cleared");
    }

    /// Bookmark the active page, or remove its bookmark.
    fn toggle_bookmark(&mut self) {
        let Some(t) = self
            .active()
            .and_then(|id| self.browser.tabs().tab(id).ok())
        else {
            return;
        };
        if !rb_core::url::is_web(&t.url) {
            return;
        }
        let title = if t.title == t.url {
            ""
        } else {
            t.title.as_str()
        };
        let on = crate::library::with(|l| l.toggle_bookmark(&t.url, title));
        info!(bookmarked = on, "bookmark");
    }

    /// Act on history entry `id`, from the sidebar or the downloads page.
    fn download_action(&mut self, id: u64, action: ui::DownloadAction) -> CmdResult {
        use ui::DownloadAction as A;
        let cef = self.downloads.cef_id(id);
        let record = self
            .downloads
            .history
            .get(id)
            .cloned()
            .ok_or_else(|| format!("no download {id}"))?;
        let engine = self.browser.engine();
        match (action, cef) {
            (A::Cancel, Some(c)) => engine.cancel_download(c),
            (A::Pause, Some(c)) => engine.pause_download(c),
            (A::Resume, Some(c)) => {
                engine.resume_download(c);
            }
            (A::Show, _) => {
                let path = if record.path.exists() {
                    record.path.clone()
                } else {
                    // Gone: show the folder it was in.
                    record.path.parent().map(PathBuf::from).unwrap_or_default()
                };
                show_in_folder(&path);
            }
            (A::Remove, _) => self.forget_download(id),
            (A::Retry, _) => {
                // This run's failed download: Chromium resumes it.
                let failed = record.state == rb_session::downloads::RecordState::Failed;
                if failed && cef.is_some_and(|c| engine.resume_download(c)) {
                    return Ok(());
                }
                if !rb_core::url::is_web(&record.url) {
                    return Err("this download cannot be fetched again".into());
                }
                // Through a loaded tab of this window, so it uses this
                // window's profile.
                let tab = self
                    .loaded_active()
                    .ok_or("open a page in this window to download again")?;
                self.browser.engine().start_download(tab, &record.url)?;
                if record.state != rb_session::downloads::RecordState::Done {
                    // The new download replaces the one that did not finish.
                    self.forget_download(id);
                }
            }
            _ => return Err(format!("download {id} is not running").into()),
        }
        Ok(())
    }

    /// Take a download off the history (and the engine's list).
    fn forget_download(&mut self, id: u64) {
        if let Some(c) = self.downloads.remove(id) {
            self.browser.engine().remove_download(c);
        }
        self.downloads.save_if_dirty();
    }

    /// Whether the tab's page came over a secure connection. An error page
    /// (a certificate error, say) is never secure: Chromium's entry for it
    /// can still describe the page before. While a page loads, Chromium's
    /// entry is the one being loaded, not yet secure, while the address
    /// bar still shows the page before: the answer for that page is kept.
    fn is_secure(&self, tab: TabId) -> bool {
        let mut seen = self.secure_seen.borrow_mut();
        if self.browser.failed_url(tab).is_some() {
            seen.insert(tab, false);
            return false;
        }
        if self.browser.is_loading(tab) {
            if let Some(&known) = seen.get(&tab) {
                return known;
            }
        }
        let secure = self.browser.engine().is_secure(tab);
        seen.insert(tab, secure);
        secure
    }

    fn ui_state(&self, live: &[rb_engine_cef::Download]) -> UiState {
        let tabs = self.browser.tabs();
        let active = self.active();
        let active_tab = active.and_then(|id| tabs.tab(id).ok());
        let (can_back, can_forward) =
            active.map_or((false, false), |id| self.browser.engine().history_state(id));
        let list: Vec<UiTab> = tabs
            .tabs_in(self.workspace)
            .map(|it| {
                it.map(|t| UiTab {
                    id: t.id.0,
                    // Until the page reports a title, the store holds the URL.
                    title: if ui::is_new_tab(&t.url) {
                        "New tab".to_owned()
                    } else if t.title.is_empty() || t.title == t.url {
                        ui::display_url(&t.url)
                    } else {
                        t.title.clone()
                    },
                    host: ui::host_of(&t.url),
                    state: ui::state_name(t.state),
                    audible: t.signals.audible,
                    saved_fields: t.snapshot.as_ref().map_or(0, |s| s.fields),
                    pinned: t.pinned,
                    keep_awake: t.signals.keep_awake,
                    group: t.group.map(|g| g.0),
                })
                .collect()
            })
            .unwrap_or_default();
        let groups = tabs
            .groups_in(self.workspace)
            .map(|g| UiGroup {
                id: g.id.0,
                name: g.name.clone(),
                color: g.color % ui::GROUP_COLORS,
                collapsed: g.collapsed,
            })
            .collect();
        let workspaces = tabs
            .workspaces()
            .map(|w| UiWorkspace {
                id: w.id.0,
                name: w.name.clone(),
                tabs: w.order.len(),
                color: w.color,
                icon: w.icon.clone(),
            })
            .collect();
        // Memory is shared by all workspaces, so count every tab.
        let count = |states: &[rb_core::TabState]| {
            tabs.tabs().filter(|t| states.contains(&t.state)).count()
        };
        use rb_core::TabState as S;
        UiState {
            private: self.private,
            active: active.map(|id| id.0),
            // A new tab's address field is empty, ready to type in.
            url: active_tab
                .map(|t| t.url.clone())
                .filter(|u| !ui::is_new_tab(u))
                .unwrap_or_default(),
            bookmarked: active_tab
                .filter(|t| rb_core::url::is_web(&t.url))
                .map(|t| crate::library::with(|l| l.is_bookmarked(&t.url))),
            can_back,
            can_forward,
            blocked: active.map_or(0, |id| self.browser.engine().blocked_count(id)),
            secure: active.is_some_and(|id| self.is_secure(id)),
            devtools: active_tab.is_some_and(|t| t.signals.devtools_attached),
            zoom: self
                .page_active()
                .map_or(100, |id| self.browser.engine().zoom_percent(id)),
            can_reopen: !self.closed_tabs.is_empty(),
            shields: crate::filter_lists::active(),
            memory: UiMemory {
                bytes: self.last_memory,
                system_bytes: self.system_memory,
                live: count(&[S::Active, S::Hidden]),
                frozen: count(&[S::Frozen]),
                sleeping: count(&[S::Discarded, S::Unloaded]),
                hidden: count(&[S::Hidden]),
            },
            tabs: list,
            groups,
            workspace: self.workspace.0,
            workspaces,
            downloads: self.downloads.panel(live),
            downloads_button: self.downloads.button(),
            downloads_open: self.downloads_page.as_ref().is_some_and(|p| p.page.open),
            close_warning: self.close_warning.get(),
            prompt: active
                .and_then(|id| self.browser.engine().prompt_for(id))
                .map(|p| ui::UiPrompt {
                    id: p.id,
                    site: p.site,
                    text: p.text,
                    kinds: p.kinds,
                }),
        }
    }

    fn push_ui(&mut self, live: &[rb_engine_cef::Download]) {
        if !self.ui_ready {
            return;
        }
        let json = match serde_json::to_string(&self.ui_state(live)) {
            Ok(json) => json,
            Err(e) => return error!(error = %e, "could not serialize UI state"),
        };
        if json == self.ui_sent {
            return;
        }
        // JSON is a valid JS expression; titles are rendered with textContent.
        // A page that has not loaded yet skips this and asks again with `ready`.
        self.run_in_ui(&format!("window.rb && rb.render({json});"));
        self.ui_sent = json;
    }

    /// Have the sidebar open the toolbar and the command bar as its child
    /// windows, writing their pages into them. A child window of a page runs
    /// in that page's process; three separate `data:` pages would each get a
    /// process of their own (unique origins never share one).
    fn open_ui_children(&self) {
        let Some(host) = self.ui.browser().and_then(|b| b.host()) else {
            return error!("could not open the toolbar and command bar");
        };
        for (id, name, html) in [
            (1, "ferro-toolbar", TOOLBAR_HTML),
            (2, "ferro-palette", PALETTE_HTML),
            (3, "ferro-downloads", DOWNLOADS_HTML),
            (4, "ferro-library", LIBRARY_HTML),
            (5, "ferro-settings", SETTINGS_HTML),
            (6, "ferro-newtab", NEW_TAB_HTML),
            (7, "ferro-find", FIND_HTML),
        ] {
            let html = serde_json::to_string(&ui_html(html)).unwrap_or_default();
            let code = format!(
                "{{ const w = window.open('', '{name}'); \
                 if (w) {{ w.document.open(); w.document.write({html}); w.document.close(); }} }}"
            );
            // `window.open` needs a user gesture, which `execute_java_script`
            // does not give; CDP's `Runtime.evaluate` can. Opening a window
            // uses the gesture up, hence one call per view.
            let message = serde_json::json!({
                "id": id,
                "method": "Runtime.evaluate",
                "params": { "expression": code, "userGesture": true },
            });
            if host.send_dev_tools_message(Some(message.to_string().as_bytes())) == 0 {
                error!(name, "could not open a UI view");
            }
        }
    }

    /// A UI child view arrived: put it in its place.
    fn attach_ui_child(&mut self, name: &str, view: BrowserView) {
        let attached = match name {
            "ferro-toolbar" if self.toolbar.is_none() => {
                self.toolbar_slot
                    .add_child_view(Some(&mut View::from(&view)));
                self.toolbar_slot.layout();
                self.toolbar = Some(view);
                true
            }
            "ferro-downloads" => self.downloads_page.as_mut().is_some_and(|p| {
                p.shown = None;
                p.page.attach(view)
            }),
            "ferro-library" => self.library_page.as_mut().is_some_and(|p| {
                p.shown = None;
                p.page.attach(view)
            }),
            "ferro-settings" => self.settings_page.as_mut().is_some_and(|p| {
                p.shown = None;
                p.page.attach(view)
            }),
            "ferro-newtab" => self.new_tab_page.as_mut().is_some_and(|p| {
                p.shown = None;
                p.page.attach(view)
            }),
            "ferro-find" => self.find_bar.as_mut().is_some_and(|p| p.page.attach(view)),
            "ferro-palette" => self.palette.as_mut().is_some_and(|p| p.page.attach(view)),
            _ => false,
        };
        if !attached {
            warn!(name, "unexpected UI view");
        }
        self.ui_sent.clear();
        self.refresh();
    }

    fn run_in_ui(&self, code: &str) {
        for view in std::iter::once(&self.ui).chain(self.toolbar.as_ref()) {
            run_js(Some(view), code);
        }
    }

    fn handle_ui(&mut self, body: &str) {
        let command = match ui::parse_command(body) {
            Ok(c) => c,
            Err(e) => return warn!(error = %e, "ignoring malformed UI message"),
        };
        debug!(?command, "ui");
        match command {
            // Nothing in the browser changes with these.
            UiCommand::PaletteQuery { q } => return self.palette_query(&q),
            UiCommand::Icons { sites } => {
                return self.send_icons(sites.into_iter().take(ICON_ASK_LIMIT));
            }
            UiCommand::PaletteSize { height } => {
                if let Some(p) = self.palette.as_mut() {
                    p.height = height;
                }
                return self.place_palette();
            }
            UiCommand::FocusSidebar => {
                View::from(&self.ui).request_focus();
                return;
            }
            command => {
                if let Err(e) = self.ui_command(command) {
                    warn!(error = %e, "UI command failed");
                }
            }
        }
        self.pump();
        self.refresh();
    }

    fn ui_command(&mut self, command: UiCommand) -> CmdResult {
        let now = self.now();
        let tab = rb_core::TabId;
        match command {
            UiCommand::Ready => {
                self.ui_ready = true;
                self.ui_sent.clear();
                // The first `ready` is the sidebar's: it can now open the
                // other UI views.
                if !self.ui_children_asked {
                    self.ui_children_asked = true;
                    self.open_ui_children();
                }
            }
            UiCommand::Activate { tab: id } => self.browser.activate(tab(id), now)?,
            UiCommand::Close { tab: id } => self.close_tab(tab(id), now)?,
            UiCommand::NewTab => self.shortcut(Shortcut::NewTab)?,
            UiCommand::NewPrivateWindow => self.shortcut(Shortcut::NewPrivateWindow)?,
            UiCommand::Navigate { input } => match (ui::to_url(&input), self.active()) {
                (Some(url), Some(id)) => {
                    self.upgraded.remove(&id);
                    if ui::upgraded(&input, &url) {
                        self.upgraded.insert(id, (url.clone(), false));
                    }
                    self.browser
                        .engine_mut()
                        .execute(Command::Navigate { tab: id, url })?
                }
                (Some(url), None) => self.open_tab(self.workspace, &url)?,
                (None, _) => {}
            },
            UiCommand::Back => self.shortcut(Shortcut::Back)?,
            UiCommand::Forward => self.shortcut(Shortcut::Forward)?,
            UiCommand::Reload => self.shortcut(Shortcut::Reload)?,
            UiCommand::SleepOthers => self.shortcut(Shortcut::SleepOthers)?,
            UiCommand::DevTools => self.shortcut(Shortcut::DevTools)?,
            UiCommand::Downloads => self.shortcut(Shortcut::Downloads)?,
            UiCommand::Palette => self.shortcut(Shortcut::CommandBar)?,
            UiCommand::Permission { id, allow } => {
                self.browser.engine().answer_prompt(id, allow);
                self.focus_active();
            }
            UiCommand::Download { id, action } => self.download_action(id, action)?,
            UiCommand::ClearDownloads => self.browser.engine().clear_downloads(),
            UiCommand::ClearDownloadHistory => {
                for cef in self.downloads.clear() {
                    self.browser.engine().remove_download(cef);
                }
                self.downloads.save_if_dirty();
            }
            UiCommand::DownloadsClose => self.close_downloads_page(),
            UiCommand::Bookmark => self.toggle_bookmark(),
            UiCommand::Library { view } => self.toggle_library_page(view),
            UiCommand::LibraryClose => self.close_library_page(true),
            UiCommand::LibraryQuery { q } => {
                if let Some(p) = self.library_page.as_mut() {
                    p.q = q;
                }
            }
            UiCommand::LibraryOpen { url } => {
                if !rb_core::url::is_web(&url) {
                    return Err("the library opens web pages only".into());
                }
                self.close_library_page(false);
                self.open_tab(self.workspace, &url)?;
            }
            UiCommand::NewTabOpen { url, new_tab } => {
                if !rb_core::url::is_web(&url) {
                    return Err("the new-tab page opens web pages only".into());
                }
                match self.active() {
                    Some(tab) if !new_tab => self
                        .browser
                        .engine_mut()
                        .execute(Command::Navigate { tab, url })?,
                    _ => self.open_tab(self.workspace, &url)?,
                }
            }
            UiCommand::NewTabRemoveSite { site } => {
                crate::library::with(|l| l.remove_site(&site));
            }
            UiCommand::HistoryRemove { url } => crate::library::with(|l| l.remove_page(&url)),
            UiCommand::HistoryClear => crate::library::with(Library::clear_history),
            UiCommand::BookmarkRemove { id } => crate::library::with(|l| l.remove_bookmark(id)),
            UiCommand::BookmarkRename { id, title } => {
                crate::library::with(|l| l.rename_bookmark(id, &title));
            }
            UiCommand::AskWhereToSave { on } => set_ask_where_to_save(on),
            UiCommand::Settings => self.toggle_settings_page(),
            UiCommand::SettingsClose => self.close_settings_page(true),
            UiCommand::SetSearchEngine { engine } => {
                settings::update(|s| s.search_engine = engine);
            }
            UiCommand::SetSleepAfter { after } => {
                settings::update(|s| s.sleep_after = after);
                self.follow_settings();
            }
            UiCommand::SetAdBlocking { on } => {
                settings::update(|s| s.ad_blocking = on);
                crate::filter_lists::set_enabled(on);
                info!(on, "ad blocking");
            }
            UiCommand::RefreshFilterLists => crate::filter_lists::refresh(true),
            UiCommand::ZoomReset => self.shortcut(Shortcut::Zoom(Zoom::Reset))?,
            UiCommand::Find => self.open_find()?,
            UiCommand::FindQuery { q } => self.find_query(q)?,
            UiCommand::FindStep { forward } => self.find_step(forward)?,
            UiCommand::FindClose => self.close_find(true),
            UiCommand::ReopenTab => self.reopen_tab()?,
            UiCommand::Print => self.shortcut(Shortcut::Print)?,
            UiCommand::ClearData {
                history,
                downloads,
                cookies,
                cache,
            } => self.clear_data(history, downloads, cookies, cache),
            UiCommand::CloseWarning { close } => {
                self.close_warning.set(None);
                if close {
                    // Closing cancels the running downloads (and deletes
                    // their partial files).
                    self.close_requested = true;
                } else {
                    self.focus_active();
                }
            }
            UiCommand::PaletteRun { id, q } => self.palette_run(&id, &q)?,
            UiCommand::PaletteClose => self.close_palette(true),
            UiCommand::PaletteQuery { .. }
            | UiCommand::PaletteSize { .. }
            | UiCommand::Icons { .. }
            | UiCommand::FocusSidebar => {} // Handled in `handle_ui`.
            UiCommand::Pin { tab: id, pinned } => {
                self.browser.tabs_mut().set_pinned(tab(id), pinned)?
            }
            UiCommand::KeepAwake { tab: id, on } => {
                self.browser.set_keep_awake(tab(id), on, now)?
            }
            UiCommand::SwitchWorkspace { workspace } => {
                self.switch_workspace(WorkspaceId(workspace))?
            }
            UiCommand::NewWorkspace => self.new_workspace()?,
            UiCommand::RenameWorkspace { workspace, name } => {
                let name = ui::clean_name(&name);
                if !name.is_empty() {
                    self.browser
                        .tabs_mut()
                        .rename_workspace(WorkspaceId(workspace), name)?;
                }
            }
            UiCommand::WorkspaceStyle {
                workspace,
                color,
                icon,
            } => self.browser.tabs_mut().set_workspace_style(
                WorkspaceId(workspace),
                color.filter(|c| *c < ui::GROUP_COLORS),
                icon.as_deref().and_then(ui::clean_icon),
            )?,
            UiCommand::DeleteWorkspace { workspace } => {
                self.delete_workspace(WorkspaceId(workspace))?
            }
            UiCommand::MoveToWorkspace { tab: id, workspace } => {
                self.browser
                    .move_to_workspace(tab(id), WorkspaceId(workspace), now)?
            }
            UiCommand::NewGroup { tab: id } => self.new_group(tab(id))?,
            UiCommand::SetGroup { tab: id, group } => self
                .browser
                .tabs_mut()
                .set_group(tab(id), group.map(GroupId))?,
            UiCommand::RenameGroup { group, name } => {
                self.browser.tabs_mut().group_mut(GroupId(group))?.name = ui::clean_name(&name)
            }
            UiCommand::GroupColor { group, color } => {
                self.browser.tabs_mut().group_mut(GroupId(group))?.color = color % ui::GROUP_COLORS
            }
            UiCommand::CollapseGroup { group, collapsed } => {
                self.browser.tabs_mut().group_mut(GroupId(group))?.collapsed = collapsed
            }
            UiCommand::Ungroup { group } => {
                self.browser.tabs_mut().remove_group(GroupId(group))?;
            }
            UiCommand::CloseGroup { group } => self.browser.close_group(GroupId(group), now)?,
            UiCommand::MoveTab {
                tab: id,
                before,
                group,
            } => self.browser.tabs_mut().move_tab_before(
                tab(id),
                before.map(rb_core::TabId),
                group.map(GroupId),
            )?,
        }
        Ok(())
    }

    /// Open `url` in a new tab of workspace `ws` and show it.
    fn open_tab(&mut self, ws: WorkspaceId, url: &str) -> CmdResult {
        let now = self.now();
        let id = self.browser.open(ws, url, now)?;
        Ok(self.browser.activate(id, now)?)
    }

    /// Go back or forward in the active tab's history.
    fn go(&mut self, back: bool) -> CmdResult {
        let Some(tab) = self.active() else {
            return Ok(());
        };
        let cmd = if back {
            Command::GoBack { tab }
        } else {
            Command::GoForward { tab }
        };
        Ok(self.browser.engine_mut().execute(cmd)?)
    }

    /// Show workspace `to`. An empty workspace gets a new tab.
    fn switch_workspace(&mut self, to: WorkspaceId) -> CmdResult {
        let shown = self
            .browser
            .switch_workspace(self.workspace, to, self.now())?;
        self.workspace = to;
        if shown.is_none() {
            let home = self.home.clone();
            self.open_tab(to, &home)?;
        }
        info!(workspace = %to, "switched workspace");
        self.focus_active();
        Ok(())
    }

    fn new_workspace(&mut self) -> CmdResult {
        let names: Vec<String> = self
            .browser
            .tabs()
            .workspaces()
            .map(|w| w.name.clone())
            .collect();
        let name = (2..)
            .map(|n| format!("Space {n}"))
            .find(|n| !names.contains(n))
            .expect("some number is free");
        let ws = self.browser.add_workspace(&name);
        self.switch_workspace(ws)?;
        // The sidebar asks for a name next: keep the keyboard there.
        View::from(&self.ui).request_focus();
        Ok(())
    }

    /// Delete a workspace and its tabs. Deleting the one on screen shows the
    /// one before it (or after it) first. The last one cannot be deleted.
    fn delete_workspace(&mut self, ws: WorkspaceId) -> CmdResult {
        let ids: Vec<WorkspaceId> = self.browser.tabs().workspaces().map(|w| w.id).collect();
        let Some(pos) = ids.iter().position(|w| *w == ws) else {
            return Err(format!("unknown workspace {ws}").into());
        };
        if ids.len() == 1 {
            return Err("the last workspace cannot be deleted".into());
        }
        if ws == self.workspace {
            let other = if pos > 0 { ids[pos - 1] } else { ids[pos + 1] };
            self.switch_workspace(other)?;
        }
        Ok(self.browser.remove_workspace(ws)?)
    }

    /// Put `tab` in a new, unnamed group, in the first colour not used yet.
    fn new_group(&mut self, tab: rb_core::TabId) -> CmdResult {
        let tabs = self.browser.tabs();
        let ws = tabs.tab(tab)?.workspace;
        let used: Vec<u8> = tabs.groups_in(ws).map(|g| g.color).collect();
        // Blue first, grey last.
        let color = (1..ui::GROUP_COLORS)
            .chain([0])
            .find(|c| !used.contains(c))
            .unwrap_or(u8::try_from(used.len()).unwrap_or(0) % ui::GROUP_COLORS);
        let tabs = self.browser.tabs_mut();
        let group = tabs.add_group(ws, "", color)?;
        Ok(tabs.set_group(tab, Some(group))?)
    }

    fn update_title(&self) {
        let title = self
            .active()
            .and_then(|id| self.browser.tabs().tab(id).ok())
            .map_or("", |t| {
                if ui::is_new_tab(&t.url) {
                    "New tab"
                } else {
                    t.title.as_str()
                }
            });
        let name = if self.private {
            "Ferro Private"
        } else {
            "Ferro"
        };
        let text = if title.is_empty() {
            name.to_owned()
        } else {
            format!("{title} — {name}")
        };
        self.window.set_title(Some(&CefString::from(text.as_str())));
    }

    fn cycle(&mut self, step: isize) {
        let Ok(order) = self
            .browser
            .tabs()
            .tabs_in(self.workspace)
            .map(|it| it.map(|t| t.id).collect::<Vec<_>>())
        else {
            return;
        };
        if order.is_empty() {
            return;
        }
        let current = self
            .active()
            .and_then(|a| order.iter().position(|t| *t == a))
            .unwrap_or(0);
        let next = order[(current as isize + step).rem_euclid(order.len() as isize) as usize];
        let now = self.now();
        if let Err(e) = self.browser.activate(next, now) {
            warn!(error = %e, "switch tab failed");
        }
    }

    /// A keyboard shortcut (or the same command from the UI).
    fn handle(&mut self, shortcut: Shortcut) {
        if let Err(e) = self.shortcut(shortcut) {
            warn!(?shortcut, error = %e, "shortcut failed");
        }
        self.pump();
        self.refresh();
    }

    fn shortcut(&mut self, shortcut: Shortcut) -> CmdResult {
        let now = self.now();
        let active = self.active();
        match (shortcut, active) {
            (Shortcut::NewTab, _) => {
                let home = self.home.clone();
                self.open_tab(self.workspace, &home)?;
            }
            (Shortcut::CloseTab, Some(id)) => self.close_tab(id, now)?,
            (Shortcut::ReopenTab, _) => self.reopen_tab()?,
            (Shortcut::Find, _) => self.open_find()?,
            (Shortcut::FindNext | Shortcut::FindPrevious, _) => {
                self.find_step(shortcut == Shortcut::FindNext)?
            }
            (Shortcut::Zoom(step), _) => {
                if let Some(tab) = self.page_active() {
                    self.browser.engine().zoom(tab, step)?;
                }
            }
            (Shortcut::Print, _) => {
                if let Some(tab) = self.page_active() {
                    self.browser.engine().print(tab)?;
                }
            }
            (Shortcut::NextTab, _) => self.cycle(1),
            (Shortcut::PreviousTab, _) => self.cycle(-1),
            (Shortcut::Reload, Some(tab)) => {
                self.browser.engine_mut().execute(Command::Reload { tab })?
            }
            (Shortcut::SleepOthers, _) => {
                let n = self.browser.sleep_hidden_tabs(now);
                info!(discarded = n, "slept hidden tabs");
            }
            (Shortcut::CommandBar, _) => self.toggle_palette(),
            (Shortcut::NewPrivateWindow, _) => open_private_window(),
            (Shortcut::Downloads, _) => self.toggle_downloads_page(),
            (Shortcut::Bookmark, _) => self.toggle_bookmark(),
            (Shortcut::History, _) => self.toggle_library_page(ui::LibraryView::History),
            (Shortcut::Bookmarks, _) => self.toggle_library_page(ui::LibraryView::Bookmarks),
            (Shortcut::Settings, _) => self.toggle_settings_page(),
            (Shortcut::DevTools, Some(id)) => {
                let open = self.browser.engine_mut().toggle_devtools(id)?;
                info!(tab = %id, open, "devtools");
            }
            (Shortcut::MoveTabUp | Shortcut::MoveTabDown, Some(id)) => self
                .browser
                .tabs_mut()
                .move_step(id, shortcut == Shortcut::MoveTabDown)?,
            (Shortcut::Workspace(n), _) => {
                let ids: Vec<WorkspaceId> =
                    self.browser.tabs().workspaces().map(|w| w.id).collect();
                let target = match n {
                    Some(n) => ids.get(usize::from(n)).copied(),
                    None => ids.last().copied(),
                };
                if let Some(to) = target.filter(|to| *to != self.workspace) {
                    self.switch_workspace(to)?;
                }
            }
            (Shortcut::Back | Shortcut::Forward, _) => self.go(shortcut == Shortcut::Back)?,
            (Shortcut::FocusAddress, _) => {
                if let Some(toolbar) = &self.toolbar {
                    View::from(toolbar).request_focus();
                }
                run_js(self.toolbar.as_ref(), "window.rb && rb.focusAddress();");
            }
            // Commands on the active tab, with none.
            (Shortcut::CloseTab | Shortcut::Reload | Shortcut::DevTools, None)
            | (Shortcut::MoveTabUp | Shortcut::MoveTabDown, None) => {}
        }
        Ok(())
    }

    fn tick(&mut self) {
        self.pump();
        let now = self.now();
        self.ticks += 1;
        if let Some(scenario) = self.scenario.as_mut() {
            if !scenario.tick(&mut self.browser, self.workspace, now) {
                let report = scenario.report();
                println!("{report}");
                if let Err(e) = std::fs::write(&self.scenario_out, &report) {
                    error!(path = %self.scenario_out, error = %e, "could not write scenario report");
                }
                self.scenario = None;
                self.close_requested = true;
            }
            self.refresh();
            return;
        }
        self.save_session(false);
        if self.ticks % MEMORY_EVERY_TICKS == 1 {
            let (bytes, pressure) = sample_system();
            self.last_memory = bytes;
            self.last_pressure = pressure;
        }
        if self.ticks % PLAN_EVERY_TICKS == 0 {
            let system = SystemInfo {
                now,
                pressure: self.last_pressure,
                browser_bytes: self.last_memory,
                budget_bytes: None,
                on_battery: false,
            };
            for action in self.browser.tick(&system) {
                info!(?action, "lifecycle");
            }
        }
        self.refresh();
    }
}

/// Total PSS of our process tree (browser + CEF subprocesses) and OS pressure.
fn sample_system() -> (Option<u64>, Pressure) {
    let bytes = match rb_metrics::sample_tree(std::process::id()) {
        Ok(procs) => Some(procs.iter().map(|p| p.pss).sum()),
        Err(e) => {
            warn!(error = %e, "memory sampling failed");
            None
        }
    };
    let pressure =
        rb_metrics::sample_pressure(rb_metrics::PsiThresholds::default()).unwrap_or_default();
    (bytes, pressure)
}

/// Run `f` on a window's shell. `None` if the window is gone, or if the
/// shells are busy (a CEF callback re-entered): callers skip rather than
/// panic across the FFI boundary.
fn with_shell<R>(key: WindowKey, f: impl FnOnce(&mut Shell) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut shells = cell.try_borrow_mut().ok()?;
        shells.iter_mut().find(|s| s.key == key).map(f)
    })
}

fn on_shortcut(key: WindowKey, shortcut: Shortcut) {
    // Skipped if a shortcut arrives while the app is busy.
    with_shell(key, |app| app.handle(shortcut));
}

/// A reply the engine awaited has arrived, or a download or permission
/// request changed (UI thread).
fn on_engine_reply(key: WindowKey) {
    with_shell(key, |app| {
        app.poll_backdrop();
        app.refresh();
    });
}

/// Open the folder holding a download in the system's file manager, with
/// the file selected where the platform allows. Never opens the file itself.
fn show_in_folder(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn();
    #[cfg(target_os = "windows")]
    let result = {
        // Explorer wants `/select,"C:\a b\f.txt"`. `arg` would quote the whole
        // `/select,...` when the path has a space, which Explorer ignores and
        // opens Documents instead. Windows paths cannot contain `"`.
        use std::os::windows::process::CommandExt;
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(path);
        arg.push("\"");
        std::process::Command::new("explorer").raw_arg(arg).spawn()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = match path.parent() {
        Some(dir) => std::process::Command::new("xdg-open").arg(dir).spawn(),
        None => return,
    };
    match result {
        // Reap it, so it does not linger as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => warn!(error = %e, "could not open the downloads folder"),
    }
}

/// UI → core message (UI thread). Queued, then handled as soon as `APP` is free.
fn on_ui_message(key: WindowKey, body: &str) {
    UI_INBOX.with(|q| q.borrow_mut().push_back((key, body.to_owned())));
    drain_ui_inbox();
}

fn drain_ui_inbox() {
    APP.with(|cell| {
        let Ok(mut shells) = cell.try_borrow_mut() else {
            return;
        };
        while let Some((key, body)) = UI_INBOX.with(|q| q.borrow_mut().pop_front()) {
            if let Some(app) = shells.iter_mut().find(|s| s.key == key) {
                app.handle_ui(&body);
            }
        }
    });
}

/// Open a private window once the current callback has returned (creating
/// a window builds its shell, which needs `APP`).
fn open_private_window() {
    let mut task = OpenWindowTask::new(true);
    post_task(ThreadId::UI, Some(&mut task));
}

fn create_window(private: bool) {
    let key = NEXT_WINDOW.with(|n| n.replace(n.get() + 1));
    let mut delegate = MainWindow::new(key, private);
    window_create_top_level(Some(&mut delegate));
}

/// The tick loop. It runs every `TICK_MS`, and every `QUIT_TICK_MS` while
/// a quit waits for snapshots, which take a few CDP round trips each.
fn schedule_tick() {
    if TICKING.with(|t| t.replace(true)) {
        return;
    }
    let mut task = TickTask::new(true);
    post_delayed_task(ThreadId::UI, Some(&mut task), TICK_MS);
}

/// One tick now, outside the loop, to start a quit without waiting for the
/// next regular tick. It keeps itself going only while the quit is pending.
fn kick_quit() {
    let mut task = TickTask::new(false);
    post_delayed_task(ThreadId::UI, Some(&mut task), 0);
}

fn placement_rect(p: settings::WindowPlacement) -> Rect {
    Rect {
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
    }
}

/// At least a corner of `r` shows on the screen nearest to it.
fn on_a_screen(r: &Rect) -> bool {
    let Some(display) = display_get_matching_bounds(Some(r), 0) else {
        return false;
    };
    let area = display.work_area();
    // A "normal" size as big as the screen is a maximized size saved as
    // one (0.1.2 did): Restore would then look maximized.
    if r.width >= area.width && r.height >= area.height {
        return false;
    }
    let overlap = |a0: i32, a1: i32, b0: i32, b1: i32| a0.max(b0) + 100 <= a1.min(b1);
    r.width >= 400
        && r.height >= 300
        && overlap(r.x, r.x + r.width, area.x, area.x + area.width)
        && overlap(r.y, r.y + r.height, area.y, area.y + area.height)
}

thread_local! {
    /// Each window's last bounds while neither maximized, minimized nor
    /// fullscreen: where Restore takes it back to.
    static NORMAL_BOUNDS: RefCell<HashMap<WindowKey, Rect>> = RefCell::default();
}

/// Note `window`'s bounds if they are its normal (restored) ones.
fn note_normal_bounds(key: WindowKey, window: &Window) {
    if window.is_maximized() == 0 && window.is_minimized() == 0 && window.is_fullscreen() == 0 {
        NORMAL_BOUNDS.with(|n| n.borrow_mut().insert(key, window.bounds()));
    }
}

/// Remember where `window` is, for the next window: its normal size and
/// place (the one Restore goes back to), and whether it is maximized.
fn remember_placement(key: WindowKey, window: &Window) {
    if window.is_minimized() != 0 || window.is_fullscreen() != 0 {
        return;
    }
    note_normal_bounds(key, window);
    let maximized = window.is_maximized() != 0;
    let normal = NORMAL_BOUNDS.with(|n| n.borrow_mut().remove(&key));
    settings::update(|s| {
        let p = match (normal, s.window) {
            (Some(b), _) => settings::WindowPlacement {
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
                maximized,
            },
            (None, Some(old)) => settings::WindowPlacement { maximized, ..old },
            // Maximized all along: no normal size known, so the next
            // window gets the default one (see `on_a_screen`).
            (None, None) => settings::WindowPlacement {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
                maximized,
            },
        };
        s.window = Some(p);
    });
}

/// The page card inside the body panel, `gap` from its right and bottom
/// edges (0 in fullscreen).
fn lay_out_body(body: &Panel, content: &Panel, gap: i32) {
    let layout = body.set_to_box_layout(Some(&BoxLayoutSettings {
        horizontal: 1,
        cross_axis_alignment: AxisAlignment::STRETCH,
        inside_border_insets: Insets {
            top: 0,
            left: 0,
            bottom: gap,
            right: gap,
        },
        between_child_spacing: gap,
        ..Default::default()
    }));
    if let Some(layout) = layout {
        layout.set_flex_for_view(Some(&mut View::from(content)), 1);
    }
    body.layout();
}

/// Put four corner masks on the corners of `card` (window coordinates), or
/// hide them when there is no card or it is too small.
fn place_card_corners(overlays: &[OverlayController], card: Option<Rect>) {
    let card = card.filter(|c| c.width >= 2 * CARD_RADIUS && c.height >= 2 * CARD_RADIUS);
    for (overlay, corner) in overlays.iter().zip(Corner::ALL) {
        let Some(card) = &card else {
            overlay.set_visible(0);
            continue;
        };
        let right = card.x + card.width - CARD_RADIUS;
        let bottom = card.y + card.height - CARD_RADIUS;
        let (x, y) = match corner {
            Corner::TopLeft => (card.x, card.y),
            Corner::TopRight => (right, card.y),
            Corner::BottomLeft => (card.x, bottom),
            Corner::BottomRight => (right, bottom),
        };
        overlay.set_bounds(Some(&Rect {
            x,
            y,
            width: CARD_RADIUS,
            height: CARD_RADIUS,
        }));
        overlay.set_visible(1);
    }
}

/// A panel painted in one colour. CEF resets a view's background colour when
/// its theme changes (which also happens when it joins a window or an
/// overlay), so the colour is applied from `on_theme_changed`.
fn solid_panel(color: u32, size: Size, on_layout: Option<fn()>) -> Option<Panel> {
    let mut delegate = SolidPanel::new(color, size.width, size.height, on_layout);
    let panel = panel_create(Some(&mut delegate))?;
    View::from(&panel).set_background_color(color);
    Some(panel)
}

/// The corner masks of the page and DevTools cards (hidden until placed). Each is a
/// translucent overlay holding one panel per run of `corners::mask`. They
/// are created before the command bar, so the bar stays above them.
fn create_corners(window: &Window, ground: u32) -> Vec<OverlayController> {
    let size = Size {
        width: CARD_RADIUS,
        height: CARD_RADIUS,
    };
    let rgb = ground & 0x00FF_FFFF;
    let mut overlays = Vec::new();
    for corner in Corner::ALL {
        let Some(mask) = solid_panel(0, size.clone(), None) else {
            continue;
        };
        // Panels lay their children out (they have no absolute positioning):
        // a column of one-pixel rows, each a line of runs and clear gaps.
        mask.set_to_box_layout(Some(&BoxLayoutSettings {
            horizontal: 0,
            cross_axis_alignment: AxisAlignment::STRETCH,
            ..Default::default()
        }));
        let runs = corners::mask(CARD_RADIUS, corner);
        for y in 0..CARD_RADIUS {
            let row_size = Size {
                width: CARD_RADIUS,
                height: 1,
            };
            let Some(row) = solid_panel(0, row_size, None) else {
                continue;
            };
            row.set_to_box_layout(Some(&BoxLayoutSettings {
                horizontal: 1,
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            }));
            let mut x = 0;
            let add = |color: u32, width: i32| {
                let piece_size = Size { width, height: 1 };
                if let Some(piece) = solid_panel(color, piece_size, None) {
                    row.add_child_view(Some(&mut View::from(&piece)));
                }
            };
            for run in runs.iter().filter(|r| r.y == y) {
                if run.x > x {
                    add(0, run.x - x);
                }
                add((u32::from(run.alpha) << 24) | rgb, run.width);
                x = run.x + run.width;
            }
            if x < CARD_RADIUS {
                add(0, CARD_RADIUS - x);
            }
            mask.add_child_view(Some(&mut View::from(&row)));
        }
        let mut view = View::from(&mask);
        if let Some(overlay) = window.add_overlay_view(Some(&mut view), DockingMode::CUSTOM, 0) {
            overlays.push(overlay);
        }
    }
    overlays
}

thread_local! {
    /// A `CornersTask` is posted and has not run yet.
    static CORNERS_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// The page's bounds changed (window resized):
/// move the corner masks once the layout has settled.
fn on_page_layout() {
    if !CORNERS_PENDING.with(|p| p.replace(true)) {
        let mut task = CornersTask::new();
        post_task(ThreadId::UI, Some(&mut task));
    }
}

/// A browser-UI view (Alloy style, our own page, the UI client).
fn create_ui_view(shared: &Arc<Shared>, html: &str, size: Size) -> Option<BrowserView> {
    let mut client = rb_engine_cef::ui_client(shared.clone());
    let mut delegate = UiViewDelegate::new(size.width, size.height, shared.clone());
    let url = data_url(&ui_html(html));
    browser_view_create(
        Some(&mut client),
        Some(&CefString::from(url.as_str())),
        Some(&BrowserSettings::default()),
        None,
        None,
        Some(&mut delegate),
    )
}

fn build_window(window: Window, key: WindowKey, private: bool) {
    let Some(config) = CONFIG.with(|c| Some(c.borrow_mut().as_mut()?.for_window(private))) else {
        return;
    };
    let ground = if private { PRIVATE_GROUND } else { GROUND };

    let layout = window.set_to_box_layout(Some(&BoxLayoutSettings {
        horizontal: 1,
        cross_axis_alignment: AxisAlignment::STRETCH,
        ..Default::default()
    }));

    let shared = Shared::new(
        key,
        config.privacy,
        on_shortcut,
        on_ui_message,
        on_engine_reply,
    );
    let Some(ui) = create_ui_view(
        &shared,
        SIDEBAR_HTML,
        Size {
            width: UI_WIDTH,
            height: 600,
        },
    ) else {
        error!("could not create the sidebar view");
        return;
    };
    let mut ui_view = View::from(&ui);
    window.add_child_view(Some(&mut ui_view));

    // Right column: toolbar above the tab content.
    let Some(column) = panel_create(None) else {
        error!("could not create the content column");
        return;
    };
    let column_layout = column.set_to_box_layout(Some(&BoxLayoutSettings {
        horizontal: 0,
        cross_axis_alignment: AxisAlignment::STRETCH,
        ..Default::default()
    }));
    let mut column_view = View::from(&column);
    window.add_child_view(Some(&mut column_view));

    // The toolbar itself arrives once the sidebar has loaded.
    let Some(toolbar_slot) = solid_panel(
        ground,
        Size {
            width: 600,
            height: TOOLBAR_HEIGHT,
        },
        None,
    ) else {
        error!("could not create the toolbar slot");
        return;
    };
    toolbar_slot.set_to_fill_layout();
    let mut toolbar_view = View::from(&toolbar_slot);
    column.add_child_view(Some(&mut toolbar_view));

    // Body: the tab content, a card on the window background.
    let Some(body) = solid_panel(ground, Size::default(), None) else {
        error!("could not create the body panel");
        return;
    };
    let mut body_view = View::from(&body);
    column.add_child_view(Some(&mut body_view));

    let Some(content) = solid_panel(0xFFFF_FFFF, Size::default(), Some(on_page_layout)) else {
        error!("could not create the content panel");
        return;
    };
    content.set_to_fill_layout();
    body.add_child_view(Some(&mut View::from(&content)));
    lay_out_body(&body, &content, CARD_GAP);

    if let Some(layout) = layout {
        layout.set_flex_for_view(Some(&mut ui_view), 0);
        layout.set_flex_for_view(Some(&mut column_view), 1);
    }
    if let Some(layout) = column_layout {
        layout.set_flex_for_view(Some(&mut toolbar_view), 0);
        layout.set_flex_for_view(Some(&mut body_view), 1);
    }

    let corners = create_corners(&window, ground);
    // Under every other page: they open over it.
    let new_tab_page = OverlayPage::create(&window).map(|page| NewTabPage {
        page,
        shown: None,
        tab: None,
    });
    // Over the page but under the pages that cover it whole.
    let find_bar = OverlayPage::create(&window).map(|page| FindBar {
        page,
        q: String::new(),
        tab: None,
        shown: None,
    });
    // Under the command bar, so Ctrl+K works over the downloads page.
    let downloads_page =
        OverlayPage::create(&window).map(|page| DownloadsPage { page, shown: None });
    let library_page = OverlayPage::create(&window).map(|page| LibraryPage {
        page,
        view: ui::LibraryView::History,
        q: String::new(),
        shown: None,
    });
    let settings_page = OverlayPage::create(&window).map(|page| SettingsPage { page, shown: None });
    // A windowed CEF view cannot be transparent (only off-screen rendering
    // can), so the command bar's rounded corners get their backdrop from
    // `poll_backdrop`.
    let palette = OverlayPage::create(&window).map(|page| Palette {
        page,
        height: 120,
        backdrop: None,
    });
    // The main window's history is saved encrypted next to the session;
    // without a key (or in a private window) it stays in memory.
    let history_file = config
        .session
        .as_deref()
        .and_then(std::path::Path::parent)
        .zip(config.page_state_key.clone())
        .map(|(dir, key)| (dir.join("downloads.bin"), key));
    let downloads = DownloadStore::load(history_file);
    let Some(engine) = CefEngine::new(content.clone(), shared, config.style, private) else {
        // Never fall back to the main profile for a private window.
        error!("could not create an in-memory profile; not opening the private window");
        window.close();
        return;
    };
    let mut browser = Browser::new(engine, config.policy.clone());
    let workspace = browser.add_workspace(if private { "Private" } else { "Main" });
    let mut app = Shell {
        browser,
        ui,
        toolbar: None,
        toolbar_slot,
        ui_children_asked: false,
        window: window.clone(),
        workspace,
        home: config.home,
        started: Instant::now(),
        ticks: 0,
        last_memory: None,
        last_pressure: Pressure::Normal,
        system_memory: rb_metrics::system_memory_total().ok(),
        ui_ready: false,
        ui_sent: String::new(),
        scenario: None,
        scenario_out: config.scenario_out.clone(),
        close_requested: false,
        key,
        private,
        closing: Cell::new(false),
        quit_asked: Cell::new(false),
        quit_deadline: None,
        palette,
        downloads_page,
        library_page,
        settings_page,
        new_tab_page,
        find_bar,
        closed_tabs: Vec::new(),
        site_icons: SiteIcons::default(),
        sleep_after: settings::get().sleep_after,
        downloads,
        close_warning: Cell::new(None),
        corners,
        body,
        content,
        fullscreen: false,
        upgraded: HashMap::new(),
        secure_seen: RefCell::default(),
        session: config.session.clone().map(|path| SessionFile {
            path,
            last: RefCell::new(String::new()),
            last_saved: Cell::new(None),
            key: config.page_state_key.clone(),
            carried: RefCell::new(None),
        }),
    };

    if config.scenario.as_deref() == Some("s2") {
        app.scenario = Scenario::s2(&config.urls);
        info!(
            pages = config.urls.len().saturating_sub(1),
            "running scenario s2"
        );
    } else {
        // Restored tabs and every URL become tabs, but only the one shown
        // loads: the rest stay Unloaded until visited.
        let restored = app.restore_session();
        let now = app.now();
        let ws = app.workspace;
        let mut ids: Vec<_> = config
            .urls
            .iter()
            .filter_map(|u| app.browser.open(ws, u, now).ok())
            .collect();
        if ids.is_empty() && restored.is_none() {
            let home = app.home.clone();
            ids.extend(app.browser.open(ws, &home, now).ok());
        }
        if let Some(show) = ids.first().copied().or(restored) {
            if let Err(e) = app.browser.activate(show, now) {
                error!(error = %e, "could not load the first tab");
            }
        }
    }
    if private {
        info!("private window opened");
    }
    app.refresh();
    APP.with(|a| a.borrow_mut().push(app));

    window.show();
    // Again once shown: the native window may only exist from here.
    crate::brand::style_title_bar(&window, private);
    schedule_tick();
}

wrap_app! {
    struct RbApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(RbBrowserProcess::new())
        }

        fn on_before_command_line_processing(&self, process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            // Browser process only; Chromium passes the switches on to its children.
            let is_browser = process_type.is_none_or(|t| t.to_string().is_empty());
            if let (true, Some(cmd)) = (is_browser, command_line) {
                for switch in PRIVACY_SWITCHES {
                    cmd.append_switch(Some(&CefString::from(*switch)));
                }
                // Chromium reads only the last --disable-features: add to
                // the list CEF already passes instead of replacing it.
                let name = CefString::from("disable-features");
                let existing = CefString::from(&cmd.switch_value(Some(&name))).to_string();
                let merged = merge_features(&existing, PRIVACY_DISABLED_FEATURES);
                let merged = merge_features(&merged, HTTPS_UPGRADE_FEATURES);
                cmd.append_switch_with_value(Some(&name), Some(&CefString::from(merged.as_str())));
            }
        }
    }
}

/// Chromium switches that stop traffic the user did not ask for. Found by
/// watching the network proxy log during spike S1: without them CEF contacted
/// www.google.com, dl.google.com and gvt1.com on startup.
const PRIVACY_SWITCHES: &[&str] = &[
    // Component updater, variations, translate, and other background services.
    "disable-background-networking",
    "disable-component-update",
    "disable-domain-reliability",
    // No crash/metrics upload or field trials.
    "disable-breakpad",
    "metrics-recording-only",
    "no-pings",
    // Not a privacy switch: Chromium's "Restore pages? Chromium didn't shut
    // down correctly" bubble. Ferro restores its own tabs (and appeared
    // to show it mid-session on Windows).
    "hide-crash-restore-bubble",
];

/// Chromium features behind further startup traffic seen in a net-log (spike
/// S2): secure network time (clients2.google.com/time) and the omnibox AI-mode
/// eligibility check (www.google.com/async/folae). Spike S5 (net-log): the
/// preconnects to the default search engine (www.google.com) every few
/// seconds (PreconnectToSearch). The spellcheck dictionary download and
/// network prediction are preferences: see `profile_prefs`.
///
/// The segmentation platform keeps URL-keyed metrics of every page visited
/// in a plaintext database (`segmentation_platform/ukm_db`), outside
/// Ferro's encrypted history (ADR 0012); Ferro uses none of its results.
/// Both spellings of its feature are listed: unknown names are ignored.
const PRIVACY_DISABLED_FEATURES: &str = "PreconnectToSearch,NetworkTimeServiceQuerying,AimEnabled,AimServerEligibilityEnabled,AimServerRequestOnStartupEnabled,AimServerRequestOnIdentityChangeEnabled,SegmentationPlatform,SegmentationPlatformFeature,SegmentationPlatformUkmEngine";

/// Chromium's own upgrade of http:// addresses to https://. Ferro sends
/// typed hosts to https itself and falls back to http when that fails
/// (`Shell::http_fallback`); Chromium's upgrade then sent the fallback back
/// to https, and an http:// address typed in full stayed blank (0.1.2 QA,
/// info.cern.ch). Unknown names are ignored.
const HTTPS_UPGRADE_FEATURES: &str = "HttpsUpgrades,HttpsFirstBalancedMode,HttpsFirstBalancedModeAutoEnable,HttpsFirstModeV2ForTypicallySecureUsers,HttpsFirstModeIncognito";

/// Comma-separated feature lists `a` and `b` joined, without repeats.
fn merge_features(a: &str, b: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for f in a.split(',').chain(b.split(',')).map(str::trim) {
        if !f.is_empty() && !out.contains(&f) {
            out.push(f);
        }
    }
    out.join(",")
}

wrap_browser_process_handler! {
    struct RbBrowserProcess;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // Restored tabs load at once: block from their first request.
            crate::filter_lists::wait_for_saved();
            create_window(false);
            // Fetch the ad-blocking lists if they are missing or old.
            crate::filter_lists::refresh(false);
        }

        // Ferro started again while running: Chromium hands the start to
        // this process. Answering no (the bindings' default) makes it open
        // a stock Chromium window instead, so bring Ferro forward.
        fn on_already_running_app_relaunch(&self, _command_line: Option<&mut CommandLine>, _current_directory: Option<&CefString>) -> i32 {
            let shown = APP.with(|cell| {
                let Ok(shells) = cell.try_borrow() else { return false };
                let Some(app) = shells.iter().find(|s| !s.private).or(shells.first()) else { return false };
                if app.window.is_minimized() != 0 {
                    app.window.restore();
                }
                app.window.activate();
                true
            });
            if !shown {
                create_window(false);
            }
            1
        }
    }
}

wrap_window_delegate! {
    struct MainWindow {
        key: WindowKey,
        private: bool,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 1280, height: 800 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            if let Some(window) = window {
                crate::brand::set_window_icons(window);
                crate::brand::style_title_bar(window, self.private);
                build_window(window.clone(), self.key, self.private);
            }
        }

        // Where the last window was, if that is still on a screen; empty
        // (CEF centres the preferred size) otherwise.
        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            settings::get().window.map(placement_rect).filter(on_a_screen).unwrap_or_default()
        }

        fn on_window_bounds_changed(&self, window: Option<&mut Window>, _new_bounds: Option<&Rect>) {
            if let Some(window) = window {
                note_normal_bounds(self.key, window);
            }
        }

        fn initial_show_state(&self, _window: Option<&mut Window>) -> ShowState {
            match settings::get().window {
                Some(p) if p.maximized => ShowState::MAXIMIZED,
                _ => ShowState::NORMAL,
            }
        }

        // The Rust bindings answer no to these by default (CEF's own
        // default is yes): Windows then greys out maximize and minimize.
        fn can_resize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_maximize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_minimize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            APP.with(|cell| {
                // Never panic across the FFI boundary: if the app is busy, refuse
                // this close; the caller retries once the borrow has ended.
                let Ok(shells) = cell.try_borrow() else { return 0 };
                // No shell: the window never finished building.
                let Some(app) = shells.iter().find(|s| s.key == self.key) else { return 1 };
                if !app.closing.get() && !app.quit_asked.get() {
                    // Ask before cancelling running downloads.
                    let running = app.browser.engine().running_downloads();
                    if running > 0 {
                        if app.close_warning.replace(Some(running)).is_none() {
                            info!(running, "close asked with downloads running");
                            kick_quit();
                        }
                        return 0;
                    }
                }
                if !app.closing.get() {
                    if app.session.as_ref().is_some_and(SessionFile::page_state_on) {
                        // Snapshot open tabs first (the tick task does
                        // it, then closes the window again).
                        if !app.quit_asked.replace(true) {
                            kick_quit();
                        }
                        return 0;
                    }
                    app.save_session(true);
                    app.remember_placement();
                }
                app.closing.set(true);
                // Repeated by the tick task until every browser is ready.
                let tabs_ready = app.browser.engine().try_close_all();
                let mut ui_ready = true;
                for view in std::iter::once(&app.ui).chain(app.toolbar.as_ref()) {
                    ui_ready &= view
                        .browser()
                        .and_then(|b| b.host())
                        .is_none_or(|h| h.try_close_browser() != 0);
                }
                debug!(tabs_ready, ui_ready, "can_close");
                i32::from(tabs_ready && ui_ready)
            })
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            if self.private {
                info!("private window closed; its profile is discarded");
            }
            DESTROYED.with(|d| d.borrow_mut().push(self.key));
            remove_destroyed();
        }
    }
}

wrap_browser_view_delegate! {
    struct UiViewDelegate {
        width: i32,
        height: i32,
        shared: Arc<Shared>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: self.width, height: self.height }
        }
    }

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }

        // The UI's child views (toolbar, command bar): same style, sized by
        // the slot they go into.
        fn delegate_for_popup_browser_view(
            &self,
            _browser_view: Option<&mut BrowserView>,
            _settings: Option<&BrowserSettings>,
            _client: Option<&mut Client>,
            is_devtools: i32,
        ) -> Option<BrowserViewDelegate> {
            (is_devtools == 0).then(|| UiViewDelegate::new(600, TOOLBAR_HEIGHT, self.shared.clone()))
        }

        fn on_popup_browser_view_created(
            &self,
            _browser_view: Option<&mut BrowserView>,
            popup_browser_view: Option<&mut BrowserView>,
            is_devtools: i32,
        ) -> i32 {
            let (Some(view), 0) = (popup_browser_view, is_devtools) else { return 0 };
            let Some(name) = self.shared.take_ui_popup() else { return 0 };
            let view = view.clone();
            if with_shell(self.shared.window(), |app| app.attach_ui_child(&name, view)).is_none() {
                error!(name, "UI view arrived while the shell was busy");
            }
            1
        }
    }
}

wrap_panel_delegate! {
    struct SolidPanel {
        color: u32,
        width: i32,
        height: i32,
        on_layout: Option<fn()>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: self.width, height: self.height }
        }

        fn on_theme_changed(&self, view: Option<&mut View>) {
            if let Some(view) = view {
                view.set_background_color(self.color);
            }
        }

        fn on_layout_changed(&self, _view: Option<&mut View>, _bounds: Option<&Rect>) {
            if let Some(on_layout) = self.on_layout {
                on_layout();
            }
        }
    }

    impl PanelDelegate {}
}

wrap_task! {
    struct CornersTask;

    impl Task {
        fn execute(&self) {
            CORNERS_PENDING.with(|p| p.set(false));
            APP.with(|cell| {
                if let Ok(shells) = cell.try_borrow() {
                    for app in shells.iter() {
                        app.place_overlays();
                    }
                }
            });
        }
    }
}

wrap_task! {
    struct OpenWindowTask {
        private: bool,
    }

    impl Task {
        fn execute(&self) {
            create_window(self.private);
        }
    }
}

/// Drop the shells of destroyed windows (deferred while `APP` is busy), and
/// quit once the last window is gone.
fn remove_destroyed() {
    let empty = APP.with(|cell| {
        let Ok(mut shells) = cell.try_borrow_mut() else {
            return false;
        };
        let gone = DESTROYED.with(|d| std::mem::take(&mut *d.borrow_mut()));
        if gone.is_empty() {
            return false;
        }
        shells.retain(|s| !gone.contains(&s.key));
        shells.is_empty()
    });
    if empty {
        quit_message_loop();
    }
}

wrap_task! {
    struct TickTask {
        // The regular loop (true), or a one-off kick that ends with the quit.
        repeat: bool,
    }

    impl Task {
        fn execute(&self) {
            remove_destroyed();
            // Returns the windows to close, so that `Window::close` (which
            // calls `can_close` synchronously) runs after the borrow has ended.
            let (alive, close, quitting) = APP.with(|cell| match cell.try_borrow_mut() {
                Ok(mut shells) => {
                    let mut close = Vec::new();
                    let mut quitting = false;
                    for app in shells.iter_mut() {
                        if (app.close_requested || app.quit_asked.get()) && !app.closing.get() {
                            if app.quit_snapshots_done() {
                                app.save_session(true);
                                app.remember_placement();
                                app.closing.set(true);
                            } else {
                                quitting = true;
                            }
                        } else if !app.closing.get() {
                            app.tick();
                        }
                        if app.closing.get() {
                            close.push(app.window.clone());
                        }
                    }
                    (!shells.is_empty(), close, quitting)
                }
                // Busy (re-entered from a CEF callback): skip this tick.
                Err(_) => (true, Vec::new(), false),
            });
            for window in &close {
                window.close();
            }
            drain_ui_inbox();
            if self.repeat && !alive {
                TICKING.with(|t| t.set(false));
            }
            if alive && (self.repeat || quitting) {
                let mut task = TickTask::new(self.repeat);
                let delay = if quitting { QUIT_TICK_MS } else { TICK_MS };
                post_delayed_task(ThreadId::UI, Some(&mut task), delay);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ContentStyle, Policy, data_url, merge_features};

    fn config() -> Config {
        Config {
            urls: vec!["https://a.example/".into()],
            session: Some("session.json".into()),
            page_state_key: Some(rb_vault::Key::generate()),
            home: "https://home.example/".into(),
            style: ContentStyle::Alloy,
            privacy: None,
            scenario: None,
            scenario_out: String::new(),
            policy: Policy::default(),
        }
    }

    #[test]
    fn private_windows_get_no_session_urls_or_key() {
        let mut c = config();
        let private = c.for_window(true);
        assert!(private.urls.is_empty() && private.session.is_none());
        assert!(private.page_state_key.is_none());
        // The private window took nothing from the main window's share.
        let main = c.for_window(false);
        assert_eq!(main.urls.len(), 1);
        assert!(main.session.is_some() && main.page_state_key.is_some());
        // The command line's URLs and session go to one window only.
        let again = c.for_window(false);
        assert!(again.urls.is_empty() && again.session.is_none());
    }

    #[test]
    fn data_url_escapes_markup() {
        assert_eq!(
            data_url("<p>a b#</p>"),
            "data:text/html;charset=utf-8,%3Cp%3Ea%20b%23%3C%2Fp%3E"
        );
    }

    #[test]
    fn feature_lists_merge_without_repeats() {
        assert_eq!(merge_features("A,B", "B,C"), "A,B,C");
        assert_eq!(merge_features("", "C"), "C");
        assert_eq!(merge_features("A, ,", ""), "A");
    }
}
