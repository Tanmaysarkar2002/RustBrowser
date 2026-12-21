//! CEF implementation of [`rb_engine::Engine`].
//!
//! Spike S1 status: type-checks against `cef` 158 (`--features dox`) but has
//! **not been run yet**: the CEF binaries could not be downloaded in the
//! environment where it was written. Items marked `[verify]` are the spike's
//! open questions.
//!
//! Model: one CEF Views window. The app puts a fixed-width UI view on the left
//! and a content [`Panel`] (fill layout) on the right; every tab is a
//! [`BrowserView`] inside that panel, and only the active one is visible.
//!
//! Threading: CEF objects may only be touched on CEF's UI thread, so
//! [`CefEngine`] is `!Send` (it holds CEF ref-counted handles) and every
//! method asserts the thread in debug builds. Handlers that CEF calls on
//! other threads (resource loading runs on the IO thread) only touch
//! [`Shared`], which is `Send + Sync`.
//!
//! This crate has no `unsafe` of its own: the `cef` crate wraps the C API.
//! It is still the only crate allowed to depend on `cef` (ADR 0002).

mod audio;
pub mod downloads;
pub mod fetch;
mod history;
pub mod permissions;
mod requests;
mod snapshot;

pub use downloads::{Download, DownloadState};
pub use requests::Prompt;

use audio::AudioTracker;
use cef::*;
use rb_core::{PageSnapshot, TabId};
use rb_engine::{Command, Engine, EngineError, EngineEvent, RendererGoneReason};
use rb_privacy::{Decision, PrivacyEngine, ResourceType as Rt};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// `cef_event_flags_t` bits (stable across CEF versions).
const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;
const EVENTFLAG_ALT_DOWN: u32 = 1 << 3;

/// Browser-level keyboard shortcuts. A stand-in for the real UI until the
/// UI↔core IPC lands; handled by the app on the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
    Reload,
    /// Freeze every hidden tab now (demo of the lifecycle path).
    SleepOthers,
    /// Move focus to the address bar (Ctrl+L).
    FocusAddress,
    /// Open or close DevTools for the active tab (F12, Ctrl+Shift+I).
    DevTools,
    /// Open or close the command bar (Ctrl+K).
    CommandBar,
    /// Move the active tab one place up or down (Ctrl+Shift+PageUp/Down).
    MoveTabUp,
    MoveTabDown,
    /// Switch to the nth workspace, counted from 0 (Ctrl+1..8); `None` is
    /// the last one (Ctrl+9), as with tabs in other browsers.
    Workspace(Option<u8>),
    /// History, handled by the app so sleeping tabs keep theirs (Alt+Left/Right).
    Back,
    Forward,
    /// Open a private window (Ctrl+Shift+N).
    NewPrivateWindow,
    /// Open or close the downloads page (Ctrl+J).
    Downloads,
    /// Bookmark the active page, or remove its bookmark (Ctrl+D).
    Bookmark,
    /// Open or close the history (Ctrl+H) or the bookmarks (Ctrl+Shift+O).
    History,
    Bookmarks,
    /// Open or close the Settings page (Ctrl+,).
    Settings,
    /// Find in the page (Ctrl+F); the next or previous match (F3, Ctrl+G,
    /// with Shift for previous).
    Find,
    FindNext,
    FindPrevious,
    /// Zoom the page in, out, or back to 100% (Ctrl+=, Ctrl+-, Ctrl+0).
    Zoom(Zoom),
    /// Reopen the last closed tab (Ctrl+Shift+T).
    ReopenTab,
    /// Print the page (Ctrl+P).
    Print,
}

/// A zoom step for [`CefEngine::zoom`]: Chromium's own levels (… 90%, 100%,
/// 110%, 125% …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    Reset,
}

/// The icons a tab's page declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconUrl {
    pub tab: TabId,
    /// The page that declared them.
    pub page_url: String,
    /// Where to look, best first (see [`icon_candidates`]).
    pub icon_urls: Vec<String>,
}

/// A fetched icon: a PNG for the page it was fetched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedIcon {
    pub page_url: String,
    pub png: Vec<u8>,
}

/// Icons are fetched at most this many pixels across (16 px at 2×).
const ICON_PIXELS: u32 = 32;

/// Matches of the last search in a page: how many, and which is selected
/// (counted from 1; 0 while there are none). The find bar shows it as is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct FindResult {
    pub count: u32,
    pub active: u32,
}

/// Which window a `Shared` belongs to; passed to its callbacks.
pub type WindowKey = u32;

/// A CDP reply: (success, body).
type CdpReply = (bool, Vec<u8>);

/// State shared with handlers that may run on any CEF thread.
pub struct Shared {
    events: Mutex<Vec<EngineEvent>>,
    privacy: Option<Arc<PrivacyEngine>>,
    window: WindowKey,
    /// Called on the UI thread when the user presses a browser shortcut.
    on_shortcut: fn(WindowKey, Shortcut),
    /// Browsers created and not yet closed (tabs and UI). Window shutdown waits
    /// for zero: CEF may still return a host for a browser that is closing.
    live: AtomicUsize,
    /// Set by `try_close_all`: from then on `do_close` lets CEF close the window.
    shutting_down: AtomicBool,
    /// Called on the UI thread with each message the browser UI page sends.
    on_ui_message: fn(WindowKey, &str),
    /// Called on the UI thread when a reply in `awaited` arrives.
    on_reply: fn(WindowKey),
    /// Requests blocked per tab since its last main-frame navigation.
    blocked: Mutex<HashMap<TabId, u32>>,
    /// The latest find-in-page result per tab.
    found: Mutex<HashMap<TabId, FindResult>>,
    /// Icons pages declared since the shell last asked, and icons fetched
    /// for it (see [`CefEngine::fetch_icon`]).
    icon_urls: Mutex<Vec<IconUrl>>,
    icons: Mutex<Vec<FetchedIcon>>,
    /// CDP calls whose reply the engine reads (by message id), with the reply
    /// once it arrives: (success, body).
    awaited: Mutex<HashMap<i32, Option<CdpReply>>>,
    /// Snapshots to re-apply when the tab's page next loads at their URL.
    restores: Mutex<HashMap<TabId, PageSnapshot>>,
    /// Names of UI child views the UI asked for (`window.open`), in order,
    /// waiting for their `BrowserView`.
    ui_popups: Mutex<std::collections::VecDeque<String>>,
    /// The tab whose page is fullscreen (a video, say), if any.
    fullscreen: Mutex<Option<TabId>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("privacy", &self.privacy)
            .finish_non_exhaustive()
    }
}

impl Shared {
    pub fn new(
        window: WindowKey,
        privacy: Option<Arc<PrivacyEngine>>,
        on_shortcut: fn(WindowKey, Shortcut),
        on_ui_message: fn(WindowKey, &str),
        on_reply: fn(WindowKey),
    ) -> Arc<Self> {
        Arc::new(Self {
            window,
            events: Mutex::new(Vec::new()),
            privacy,
            on_shortcut,
            live: AtomicUsize::new(0),
            shutting_down: AtomicBool::new(false),
            on_ui_message,
            on_reply,
            blocked: Mutex::new(HashMap::new()),
            found: Mutex::new(HashMap::new()),
            icon_urls: Mutex::new(Vec::new()),
            fullscreen: Mutex::new(None),
            icons: Mutex::new(Vec::new()),
            awaited: Mutex::new(HashMap::new()),
            restores: Mutex::new(HashMap::new()),
            ui_popups: Mutex::new(std::collections::VecDeque::new()),
        })
    }

    /// Requests blocked in `tab` since its current page started loading.
    pub fn blocked_count(&self, tab: TabId) -> u32 {
        self.blocked_map().get(&tab).copied().unwrap_or(0)
    }

    fn blocked_map(&self) -> std::sync::MutexGuard<'_, HashMap<TabId, u32>> {
        self.blocked.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn awaited(&self) -> MutexGuard<'_, HashMap<i32, Option<CdpReply>>> {
        self.awaited.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The name of the next UI child view being created (see
    /// [`UI_POPUP_PREFIX`]), oldest first.
    /// The window this belongs to.
    pub fn window(&self) -> WindowKey {
        self.window
    }

    pub fn take_ui_popup(&self) -> Option<String> {
        self.ui_popups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }

    fn restores(&self) -> MutexGuard<'_, HashMap<TabId, PageSnapshot>> {
        self.restores.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn found(&self) -> MutexGuard<'_, HashMap<TabId, FindResult>> {
        self.found.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Browsers that exist right now, tabs and UI alike.
    pub fn live_browsers(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }

    fn push(&self, event: EngineEvent) {
        // A poisoned lock means a handler panicked; keep the browser alive and keep reporting.
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event);
    }
}

/// Which CEF runtime style content views use. Spike S1 compares them:
/// Alloy gives a bare view for our own UI; Chrome style supports Chrome
/// extensions and Chrome's DevTools window. `[verify]` which styles may share one window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentStyle {
    Alloy,
    Chrome,
}

impl ContentStyle {
    fn runtime_style(self) -> RuntimeStyle {
        match self {
            ContentStyle::Alloy => RuntimeStyle::ALLOY,
            ContentStyle::Chrome => RuntimeStyle::CHROME,
        }
    }
}

pub struct CefEngine {
    content: Panel,
    visible_tab: Option<TabId>,
    views: HashMap<TabId, BrowserView>,
    shared: Arc<Shared>,
    style: ContentStyle,
    devtools_message_id: i32,
    /// Per-tab CDP result observers; dropping a registration unregisters it.
    cdp_observers: HashMap<TabId, Registration>,
    /// Per-tab audible state, shared with the tab's CDP observer.
    audio: HashMap<TabId, Arc<Mutex<AudioTracker>>>,
    /// Snapshots in progress. A tab being discarded parks its view here,
    /// still loaded, until the snapshot arrives; a tab snapshotted for the
    /// session (`snapshot_open_tabs`) keeps its view in `views`.
    discarding: HashMap<TabId, Discarding>,
    /// Back/forward history of tabs that were discarded (see history.rs).
    saved_history: HashMap<TabId, history::SavedHistory>,
    /// Views whose browser is closing: they stay in the hierarchy (hidden)
    /// until CEF reports the browser closed, or for `CLOSE_GRACE`.
    closing: Vec<(TabId, BrowserView, Instant)>,
    /// A private window's in-memory profile; `None` uses the main profile.
    request_context: Option<RequestContext>,
}

/// How long a closing browser keeps its view. Removing the view in the same
/// turn as `close_browser` leaves a page with unload handlers alive until
/// shutdown (measured on YouTube, GitHub and `unload.html` in the corpus);
/// removing it a moment later completes the close at once.
const CLOSE_GRACE: Duration = Duration::from_millis(300);

/// How long a page gets to hand over its snapshot. Past this the discard is
/// called off and the page kept.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(2);

struct Discarding {
    /// The parked view of a tab being discarded; `None` when the tab stays
    /// open and only its snapshot is wanted.
    view: Option<BrowserView>,
    /// The CDP call in flight for `step`.
    message_id: i32,
    step: SnapStep,
    deadline: Instant,
}

/// The snapshot runs in the engine's isolated world, which takes three CDP
/// calls: find the main frame, find (or make) the world in it, evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapStep {
    FrameTree,
    World,
    Evaluate,
}

impl std::fmt::Debug for CefEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CefEngine")
            .field("views", &self.views.len())
            .field("style", &self.style)
            .finish_non_exhaustive()
    }
}

impl CefEngine {
    /// `content` must already be in a window and use a fill layout.
    /// `private`: the window's tabs get an off-the-record profile of their
    /// own, kept in memory: no cookies, storage, cache or history reach the
    /// disk, and nothing is shared with other windows (ADR 0010). If CEF
    /// cannot make one, this returns `None` rather than fall back to the
    /// main profile.
    pub fn new(
        content: Panel,
        shared: Arc<Shared>,
        style: ContentStyle,
        private: bool,
    ) -> Option<Self> {
        let request_context = if private {
            // An empty cache path makes an incognito context (CEF docs on
            // `cef_request_context_settings_t::cache_path`).
            let settings = RequestContextSettings::default();
            debug_assert!(settings.cache_path.to_string().is_empty());
            Some(request_context_create_context(Some(&settings), None)?)
        } else {
            None
        };
        Some(Self {
            content,
            visible_tab: None,
            views: HashMap::new(),
            shared,
            style,
            devtools_message_id: 0,
            cdp_observers: HashMap::new(),
            audio: HashMap::new(),
            discarding: HashMap::new(),
            saved_history: HashMap::new(),
            closing: Vec::new(),
            request_context,
        })
    }

    /// This window's downloads, oldest first.
    pub fn downloads(&self) -> Vec<Download> {
        requests::downloads(self.shared.window)
    }

    pub fn cancel_download(&self, id: u32) {
        requests::cancel_download(self.shared.window, id);
    }

    /// Forget finished downloads (their files stay).
    pub fn clear_downloads(&self) {
        requests::clear_downloads(self.shared.window);
    }

    pub fn pause_download(&self, id: u32) {
        requests::pause_download(self.shared.window, id);
    }

    /// Resume a paused or failed download of this run. False if Chromium
    /// no longer has it: download it again with `start_download`.
    pub fn resume_download(&self, id: u32) -> bool {
        requests::resume_download(self.shared.window, id)
    }

    /// Take a finished download off the list (its file stays).
    pub fn remove_download(&self, id: u32) -> bool {
        requests::remove_download(self.shared.window, id)
    }

    /// Downloads still running in this window.
    pub fn running_downloads(&self) -> usize {
        requests::running_downloads(self.shared.window)
    }

    /// Have every window the engine makes (DevTools) decorated by `f`,
    /// e.g. with the app's icon. Set once, at startup.
    pub fn set_window_decorator(f: fn(&Window)) {
        let _ = WINDOW_DECORATOR.set(f);
    }

    /// Show the save dialog for each new download, in every window.
    pub fn set_ask_where_to_save(ask: bool) {
        requests::set_ask_where_to_save(ask);
    }

    /// Download `url` again, through `tab`: in its window's profile, so a
    /// private window's download uses the private profile's cookies.
    pub fn start_download(&self, tab: TabId, url: &str) -> Result<(), EngineError> {
        self.host(tab)?.start_download(Some(&CefString::from(url)));
        Ok(())
    }

    /// The permission request waiting for `tab`, if any.
    pub fn prompt_for(&self, tab: TabId) -> Option<Prompt> {
        requests::prompt_for(self.shared.window, tab)
    }

    pub fn answer_prompt(&self, id: u64, allow: bool) {
        requests::answer(self.shared.window, id, allow);
    }

    /// Forget this window's permission decisions for sites on `host`.
    pub fn forget_permissions(&self, host: &str) -> usize {
        requests::forget_site(self.shared.window, host)
    }

    /// Delete the cookies and/or the HTTP cache of this window's profile
    /// (the saved one, or a private window's in-memory one). Both run in
    /// the background. False if CEF refused.
    pub fn clear_site_data(&self, cookies: bool, cache: bool) -> bool {
        let Some(context) = self
            .request_context
            .clone()
            .or_else(request_context_get_global_context)
        else {
            return false;
        };
        // Real callbacks, though CEF calls them optional: CEF 158 crashes
        // when the cache or cookies are cleared without one.
        let mut ok = true;
        if cookies {
            ok &= context.cookie_manager(None).is_some_and(|m| {
                // No URL and no name: every cookie.
                let mut done = CookiesDeleted::new();
                let deleted = m.delete_cookies(None, None, Some(&mut done)) != 0;
                m.flush_store(Some(&mut ClearDone::new("cookie store flushed")));
                deleted
            });
        }
        if cache {
            context.clear_http_cache(Some(&mut ClearDone::new("HTTP cache cleared")));
        }
        ok
    }

    /// The window's tabs use an in-memory profile.
    pub fn is_private(&self) -> bool {
        self.request_context.is_some()
    }

    fn browser(&self, tab: TabId) -> Result<Browser, EngineError> {
        self.views
            .get(&tab)
            .and_then(|v| v.browser())
            .ok_or(EngineError::NoView(tab))
    }

    /// The tab's browser host, including a view parked while it is being
    /// discarded (its snapshot still needs CDP).
    fn host(&self, tab: TabId) -> Result<BrowserHost, EngineError> {
        let parked = || {
            self.discarding
                .get(&tab)
                .and_then(|d| d.view.as_ref()?.browser())
        };
        self.browser(tab)
            .ok()
            .or_else(parked)
            .and_then(|b| b.host())
            .ok_or(EngineError::NoView(tab))
    }

    /// Send a CDP command to the tab over CEF's in-process DevTools channel.
    /// Returns its message id. The reply goes to the tab's `CdpObserver`,
    /// which keeps it for the engine if the id is in `Shared::awaited`.
    fn cdp(
        &mut self,
        tab: TabId,
        method: &str,
        params: serde_json::Value,
    ) -> Result<i32, EngineError> {
        let host = self.host(tab)?;
        if let std::collections::hash_map::Entry::Vacant(slot) = self.cdp_observers.entry(tab) {
            let tracker = self.audio.entry(tab).or_default().clone();
            let mut observer = CdpObserver::new(tab, self.shared.clone(), tracker);
            if let Some(registration) = host.add_dev_tools_message_observer(Some(&mut observer)) {
                slot.insert(registration);
            }
        }
        self.devtools_message_id += 1;
        let id = self.devtools_message_id;
        let message = serde_json::json!({ "id": id, "method": method, "params": params });
        if host.send_dev_tools_message(Some(message.to_string().as_bytes())) == 0 {
            return Err(EngineError::Failed(tab, format!("CDP {method} rejected")));
        }
        Ok(id)
    }

    /// Start discarding: ask the page for its snapshot and park the view. The
    /// discard finishes (or is called off) in `settle_discards`.
    fn start_discard(&mut self, tab: TabId) -> Result<(), EngineError> {
        if !self.views.contains_key(&tab) {
            return Err(EngineError::NoView(tab));
        }
        if let Some(old) = self.discarding.remove(&tab) {
            self.shared.awaited().remove(&old.message_id);
        }
        let message_id = self.cdp(tab, "Page.getFrameTree", serde_json::json!({}))?;
        self.shared.awaited().insert(message_id, None);
        let view = self.views.remove(&tab).ok_or(EngineError::NoView(tab))?;
        self.discarding.insert(
            tab,
            Discarding {
                view: Some(view),
                message_id,
                step: SnapStep::FrameTree,
                deadline: Instant::now() + SNAPSHOT_TIMEOUT,
            },
        );
        Ok(())
    }

    /// Snapshot every open tab without closing it, so a session saved at
    /// quit keeps what was typed (ADR 0009). Each result arrives as an
    /// `EngineEvent::Snapshot`; `snapshots_pending` says when all are in.
    /// Returns how many were started.
    pub fn snapshot_open_tabs(&mut self) -> usize {
        let tabs: Vec<TabId> = self
            .views
            .keys()
            .filter(|t| !self.discarding.contains_key(t))
            .copied()
            .collect();
        let mut started = 0;
        for tab in tabs {
            match self.cdp(tab, "Page.getFrameTree", serde_json::json!({})) {
                Ok(message_id) => {
                    self.shared.awaited().insert(message_id, None);
                    self.discarding.insert(
                        tab,
                        Discarding {
                            view: None,
                            message_id,
                            step: SnapStep::FrameTree,
                            deadline: Instant::now() + SNAPSHOT_TIMEOUT,
                        },
                    );
                    started += 1;
                }
                Err(e) => debug!(%tab, error = %e, "could not start a snapshot"),
            }
        }
        started
    }

    /// Snapshots (discards included) still waiting for the page.
    pub fn snapshots_pending(&self) -> usize {
        self.discarding.len()
    }

    /// The tab's back and forward lists (back oldest first, forward nearest
    /// first): Chromium's entries around the page plus any saved from
    /// earlier discards or a restored session. For saving the session.
    pub fn export_history(&self, tab: TabId) -> Option<(Vec<String>, Vec<String>)> {
        let saved = self.saved_history.get(&tab);
        match self.host(tab).ok().and_then(|h| live_history(&h)) {
            Some((entries, current)) => {
                history::SavedHistory::capture(saved, &entries, current).map(|s| s.into_lists())
            }
            None => saved.map(|s| s.clone().into_lists()),
        }
    }

    /// Find `text` in the tab's page: from the start of a new search, or the
    /// next (`forward`) or previous match of the same one (`next`). Results
    /// arrive in [`Self::find_result`]. Empty text stops finding.
    pub fn find(
        &self,
        tab: TabId,
        text: &str,
        forward: bool,
        next: bool,
    ) -> Result<(), EngineError> {
        let host = self.host(tab)?;
        if text.is_empty() {
            self.stop_finding(tab);
            return Ok(());
        }
        let text = CefString::from(text);
        host.find(Some(&text), i32::from(forward), 0, i32::from(next));
        if !next {
            // A new search only counts the matches; select the first, as
            // other browsers do, so the page scrolls to it.
            host.find(Some(&text), i32::from(forward), 0, 1);
        }
        Ok(())
    }

    /// Stop finding in the tab, keeping the current match selected.
    pub fn stop_finding(&self, tab: TabId) {
        if let Ok(host) = self.host(tab) {
            host.stop_finding(0);
        }
        self.shared.found().remove(&tab);
    }

    pub fn find_result(&self, tab: TabId) -> Option<FindResult> {
        self.shared.found().get(&tab).copied()
    }

    /// Icons tabs' pages declared since the last call, oldest first.
    pub fn take_icon_urls(&self) -> Vec<IconUrl> {
        std::mem::take(
            &mut *self
                .shared
                .icon_urls
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// Icons fetched since the last call.
    pub fn take_icons(&self) -> Vec<FetchedIcon> {
        std::mem::take(&mut *self.shared.icons.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Fetch an icon the tab's page declared, as its page would (same
    /// network context and shields), trying each place in turn until one
    /// gives an image. It arrives in [`Self::take_icons`].
    pub fn fetch_icon(&self, icon: &IconUrl) -> Result<(), EngineError> {
        let host = self.host(icon.tab)?;
        download_icon(
            host,
            icon.page_url.clone(),
            icon.icon_urls.clone(),
            self.shared.clone(),
        );
        Ok(())
    }

    /// Zoom the tab's page. Chromium keeps the level for the site while the
    /// browser runs.
    pub fn zoom(&self, tab: TabId, step: Zoom) -> Result<(), EngineError> {
        let command = match step {
            Zoom::In => ZoomCommand::IN,
            Zoom::Out => ZoomCommand::OUT,
            Zoom::Reset => ZoomCommand::RESET,
        };
        self.host(tab)?.zoom(command);
        Ok(())
    }

    /// The tab's zoom in percent (100 when it has no page).
    pub fn zoom_percent(&self, tab: TabId) -> u32 {
        self.host(tab)
            .map_or(100, |h| zoom_level_percent(h.zoom_level()))
    }

    /// Print the tab's page (the system's print dialog).
    pub fn print(&self, tab: TabId) -> Result<(), EngineError> {
        self.host(tab)?.print();
        Ok(())
    }

    /// Back and forward lists from a restored session, for a tab whose view
    /// does not exist yet: they work as if the tab had been discarded.
    pub fn import_history(&mut self, tab: TabId, back: Vec<String>, forward: Vec<String>) {
        match history::SavedHistory::from_lists(back, forward) {
            Some(saved) => {
                self.saved_history.insert(tab, saved);
            }
            None => {
                self.saved_history.remove(&tab);
            }
        }
    }

    /// Finish discards whose snapshot arrived; call off those whose snapshot
    /// failed or timed out (never drop a page whose state we could not save).
    fn settle_discards(&mut self, events: &mut Vec<EngineEvent>) {
        let now = Instant::now();
        let tabs: Vec<TabId> = self.discarding.keys().copied().collect();
        for tab in tabs {
            let (message_id, step, deadline) = {
                let d = &self.discarding[&tab];
                (d.message_id, d.step, d.deadline)
            };
            let reply = self.shared.awaited().get(&message_id).cloned().flatten();
            let outcome = match (reply, step) {
                (Some((true, body)), SnapStep::Evaluate) => {
                    snapshot::parse_evaluate_reply(&body).map_err(|e| e.to_string())
                }
                (Some((true, body)), _) => {
                    self.shared.awaited().remove(&message_id);
                    match self.next_snap_step(tab, step, &body) {
                        Ok(()) => continue,
                        Err(e) => Err(e),
                    }
                }
                (Some((false, body)), _) => Err(String::from_utf8_lossy(&body).into_owned()),
                (None, _) if now >= deadline => Err("timed out".into()),
                (None, _) => continue,
            };
            self.shared.awaited().remove(&message_id);
            let Some(d) = self.discarding.remove(&tab) else {
                continue;
            };
            let Some(view) = d.view else {
                // A snapshot for the session: the tab stays open.
                match outcome {
                    Ok(mut snap) => {
                        if let Some(pending) = self.shared.restores().get(&tab) {
                            if snap.fields == 0 && pending.fields > 0 {
                                snap = pending.clone();
                            }
                        }
                        debug!(%tab, fields = snap.fields, "snapshot taken for the session");
                        events.push(EngineEvent::Snapshot {
                            tab,
                            snapshot: snap,
                        });
                    }
                    Err(e) => debug!(%tab, error = %e, "session snapshot failed"),
                }
                continue;
            };
            match outcome {
                Ok(mut snap) => {
                    // A restore that never ran (the page did not load its URL
                    // again) still holds what the user typed: keep it over an
                    // empty snapshot.
                    if let Some(pending) = self.shared.restores().remove(&tab) {
                        if snap.fields == 0 && pending.fields > 0 {
                            snap = pending;
                        }
                    }
                    // Keep back/forward history around the page.
                    if let Some((entries, current)) = view
                        .browser()
                        .and_then(|b| b.host())
                        .and_then(|h| live_history(&h))
                    {
                        let prev = self.saved_history.remove(&tab);
                        if let Some(saved) =
                            history::SavedHistory::capture(prev.as_ref(), &entries, current)
                        {
                            self.saved_history.insert(tab, saved);
                        }
                    }
                    debug!(%tab, fields = snap.fields, "snapshot taken; discarding");
                    events.push(EngineEvent::Snapshot {
                        tab,
                        snapshot: snap,
                    });
                    self.destroy_view(tab, view);
                }
                Err(e) => {
                    warn!(%tab, error = %e, "snapshot failed; keeping the page");
                    self.views.insert(tab, view);
                    if let Err(e) = self.cdp(
                        tab,
                        "Page.setWebLifecycleState",
                        serde_json::json!({ "state": "active" }),
                    ) {
                        warn!(%tab, error = %e, "could not resume page after aborted discard");
                    }
                    events.push(EngineEvent::DiscardAborted { tab });
                }
            }
        }
    }

    /// Send the next CDP call of a snapshot, given the reply to `step`.
    fn next_snap_step(&mut self, tab: TabId, step: SnapStep, body: &[u8]) -> Result<(), String> {
        let (method, params, next) = match step {
            SnapStep::FrameTree => {
                let frame = snapshot::main_frame_id(body).ok_or("no main frame")?;
                (
                    "Page.createIsolatedWorld",
                    snapshot::world_params(&frame),
                    SnapStep::World,
                )
            }
            SnapStep::World => {
                let context = snapshot::world_context(body).ok_or("no isolated world")?;
                (
                    "Runtime.evaluate",
                    snapshot::evaluate_params(context),
                    SnapStep::Evaluate,
                )
            }
            SnapStep::Evaluate => return Err("snapshot already evaluated".into()),
        };
        let id = self.cdp(tab, method, params).map_err(|e| e.to_string())?;
        self.shared.awaited().insert(id, None);
        if let Some(d) = self.discarding.get_mut(&tab) {
            d.message_id = id;
            d.step = next;
        }
        Ok(())
    }

    /// Ask every tab's browser to close, for window shutdown. True once all of
    /// them are ready (beforeunload done, `do_close` called). A Views-hosted
    /// browser is only destroyed with its view or window, so the caller closes
    /// the window at that point rather than waiting for `live_browsers() == 0`.
    pub fn try_close_all(&self) -> bool {
        // Ask every browser, not just until the first refusal: each must start closing.
        self.shared.shutting_down.store(true, Ordering::Release);
        let mut all = true;
        let parked = self.discarding.values().filter_map(|d| d.view.as_ref());
        for host in self
            .views
            .values()
            .chain(parked)
            .filter_map(|bv| bv.browser()?.host())
        {
            // Close the tab's DevTools window with it.
            if host.has_dev_tools() != 0 {
                host.close_dev_tools();
                all = false;
            }
            all &= host.try_close_browser() != 0;
        }
        // Popups opened from this window close with it.
        all &= close_popups(self.shared.window);
        all
    }

    /// Browsers (tabs and UI) not yet closed.
    pub fn live_browsers(&self) -> usize {
        self.shared.live_browsers()
    }

    /// Requests blocked by shields on the tab's current page.
    pub fn blocked_count(&self, tab: TabId) -> u32 {
        self.shared.blocked_count(tab)
    }

    /// The tab whose page asked to go fullscreen, if any.
    pub fn fullscreen_tab(&self) -> Option<TabId> {
        *self
            .shared
            .fullscreen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Take the tab's page out of fullscreen (Esc, or the user left it).
    pub fn exit_fullscreen(&self, tab: TabId) {
        if let Ok(host) = self.host(tab) {
            host.exit_fullscreen(1);
        }
    }

    /// Whether the tab's page came over a connection Chromium calls secure:
    /// HTTPS with a valid certificate. False for error pages, and for a page
    /// shown despite a certificate error.
    pub fn is_secure(&self, tab: TabId) -> bool {
        self.browser(tab)
            .ok()
            .and_then(|b| b.host())
            .and_then(|h| h.visible_navigation_entry())
            .and_then(|e| e.sslstatus())
            .is_some_and(|s| s.is_secure_connection() != 0)
    }

    /// (can go back, can go forward) for a loaded tab, counting history
    /// saved when it was discarded.
    pub fn history_state(&self, tab: TabId) -> (bool, bool) {
        let Ok(browser) = self.browser(tab) else {
            return (false, false);
        };
        let (back, forward) = (browser.can_go_back() != 0, browser.can_go_forward() != 0);
        match self.saved_history.get(&tab) {
            None => (back, forward),
            Some(saved) => {
                let live = browser
                    .host()
                    .and_then(|h| live_history(&h))
                    .map_or(1, |(entries, _)| entries.len());
                (back || saved.can_back(), forward || saved.can_forward(live))
            }
        }
    }

    /// Back or forward, past the ends of Chromium's history if the tab has
    /// history saved from a discard.
    fn go(&mut self, tab: TabId, back: bool) -> Result<(), EngineError> {
        let browser = self.browser(tab)?;
        let native = if back {
            browser.can_go_back()
        } else {
            browser.can_go_forward()
        };
        if native != 0 || !self.saved_history.contains_key(&tab) {
            if back {
                browser.go_back();
            } else {
                browser.go_forward();
            }
            return Ok(());
        }
        let host = browser.host().ok_or(EngineError::NoView(tab))?;
        let Some((entries, current)) = live_history(&host) else {
            return Ok(());
        };
        let Some(saved) = self.saved_history.get_mut(&tab) else {
            return Ok(());
        };
        let step = if back {
            saved.step_back(&entries, current)
        } else {
            saved.step_forward(&entries)
        };
        if saved.is_empty() {
            self.saved_history.remove(&tab);
        }
        let Some(step) = step else { return Ok(()) };
        if step.reset {
            // Handled in the browser process, before the page runs the
            // replace below; the dropped entries are in the saved lists now.
            self.cdp(tab, "Page.resetNavigationHistory", serde_json::json!({}))?;
        }
        let frame = browser.main_frame().ok_or(EngineError::NoView(tab))?;
        let here = CefString::from(&frame.url()).to_string();
        if here.starts_with("http://")
            || here.starts_with("https://")
            || here.starts_with("file://")
        {
            // Replace, so Chromium keeps a single entry. The URL goes in as a
            // JSON string literal.
            let literal = serde_json::to_string(&step.target).unwrap_or_default();
            let js = format!("location.replace({literal});");
            frame.execute_java_script(Some(&CefString::from(js.as_str())), None, 0);
        } else {
            // An error page runs no script: load instead (one extra entry).
            frame.load_url(Some(&CefString::from(step.target.as_str())));
        }
        debug!(%tab, back, "history step past Chromium's entries");
        Ok(())
    }

    /// Open DevTools for `tab` in a window of its own, or close it if open.
    /// Returns whether DevTools is open afterwards.
    ///
    /// Not docked beside the page: CEF 158 only makes Chrome-style DevTools,
    /// and a Chrome-style browser takes the window it sits in for its own.
    /// Docked, closing it asks Ferro's window to close, and what is left of
    /// it can neither be taken out of the window (the next window switch
    /// crashes in `BrowserView::FrameColorsChanged`) nor left in (closing
    /// the window then crashes in `~BrowserView`, and each one kept ~8 MB).
    pub fn toggle_devtools(&mut self, tab: TabId) -> Result<bool, EngineError> {
        let host = self.host(tab)?;
        if host.has_dev_tools() != 0 {
            host.close_dev_tools();
            return Ok(false);
        }
        let mut client = DevToolsClient::new(tab, self.shared.clone());
        // CEF 158 only supports Chrome style for DevTools popups.
        let info = WindowInfo {
            runtime_style: RuntimeStyle::CHROME,
            ..Default::default()
        };
        // Its window is made in ContentViewDelegate::on_popup_browser_view_created.
        host.show_dev_tools(
            Some(&info),
            Some(&mut client),
            Some(&BrowserSettings::default()),
            None,
        );
        Ok(true)
    }

    /// Where the tab content is, in screen coordinates.
    pub fn content_rect_in_screen(&self) -> Rect {
        View::from(&self.content).bounds_in_screen()
    }

    /// Ask for a JPEG of what `tab` shows. Returns an id for `take_screenshot`.
    pub fn capture_screenshot(&mut self, tab: TabId) -> Result<i32, EngineError> {
        let params = serde_json::json!({ "format": "jpeg", "quality": 80, "fromSurface": true });
        let id = self.cdp(tab, "Page.captureScreenshot", params)?;
        self.shared.awaited().insert(id, None);
        Ok(id)
    }

    /// The screenshot for `id` as base64 JPEG once it has arrived; `None`
    /// while it is pending.
    pub fn take_screenshot(&mut self, id: i32) -> Option<Result<String, String>> {
        let mut awaited = self.shared.awaited();
        match awaited.get(&id) {
            Some(None) => return None,
            None => return Some(Err("no such capture".into())),
            Some(Some(_)) => {}
        }
        let (ok, body) = awaited.remove(&id).flatten()?;
        if !ok {
            return Some(Err(String::from_utf8_lossy(&body).into_owned()));
        }
        #[derive(serde::Deserialize)]
        struct Reply {
            data: String,
        }
        Some(match serde_json::from_slice::<Reply>(&body) {
            Ok(r)
                if r.data
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) =>
            {
                Ok(r.data)
            }
            Ok(_) => Err("not base64".into()),
            Err(e) => Err(e.to_string()),
        })
    }

    /// Stop waiting for a reply (its result will be dropped).
    pub fn forget_reply(&mut self, id: i32) {
        self.shared.awaited().remove(&id);
    }

    fn remove_view(&mut self, tab: TabId) -> Result<(), EngineError> {
        if let Ok(host) = self.host(tab) {
            if host.has_dev_tools() != 0 {
                host.close_dev_tools();
            }
        }
        let job = self.discarding.remove(&tab);
        if let Some(d) = &job {
            self.shared.awaited().remove(&d.message_id);
        }
        let bv = match self.views.remove(&tab) {
            Some(bv) => bv,
            None => job.and_then(|d| d.view).ok_or(EngineError::NoView(tab))?,
        };
        self.destroy_view(tab, bv);
        Ok(())
    }

    fn destroy_view(&mut self, tab: TabId, bv: BrowserView) {
        self.cdp_observers.remove(&tab);
        self.audio.remove(&tab);
        self.shared.blocked_map().remove(&tab);
        self.shared.restores().remove(&tab);
        if let Some(host) = bv.browser().and_then(|b| b.host()) {
            // Wake a frozen page first, so its unload and pagehide handlers
            // can run as on any close (the view itself goes in reap_closing).
            self.devtools_message_id += 1;
            let wake = serde_json::json!({
                "id": self.devtools_message_id,
                "method": "Page.setWebLifecycleState",
                "params": { "state": "active" },
            });
            host.send_dev_tools_message(Some(wake.to_string().as_bytes()));
            // Force: skip beforeunload. The planner never discards tabs that registered one.
            host.close_browser(1);
        }
        // Keep the view, hidden, until the browser has closed or for
        // CLOSE_GRACE: see there.
        View::from(&bv).set_visible(0);
        self.closing.push((tab, bv, Instant::now() + CLOSE_GRACE));
    }

    /// Remove the views of browsers that finished closing, or whose grace
    /// period is over (which lets a page with unload handlers finish closing).
    fn reap_closing(&mut self, events: &[EngineEvent]) {
        let now = Instant::now();
        let closed: Vec<TabId> = events
            .iter()
            .filter_map(|e| match e {
                EngineEvent::ViewClosed { tab } => Some(*tab),
                _ => None,
            })
            .collect();
        let mut keep = Vec::new();
        for (tab, bv, deadline) in std::mem::take(&mut self.closing) {
            let done = closed.contains(&tab) || bv.browser().is_none();
            if done || now >= deadline {
                let mut view = View::from(&bv);
                self.content.remove_child_view(Some(&mut view));
            } else {
                keep.push((tab, bv, deadline));
            }
        }
        self.closing = keep;
    }
}

impl Drop for CefEngine {
    /// The window is going: refuse its pending permission requests and
    /// forget its decisions and download list.
    fn drop(&mut self) {
        requests::drop_window(self.shared.window);
    }
}

impl Engine for CefEngine {
    fn execute(&mut self, cmd: Command) -> Result<(), EngineError> {
        debug_assert_ne!(
            currently_on(ThreadId::UI),
            0,
            "CefEngine used off the UI thread"
        );
        debug!(?cmd, "engine command");
        match cmd {
            Command::CreateView { tab, url, visible } => {
                if self.views.contains_key(&tab) {
                    return Err(EngineError::ViewExists(tab));
                }
                if let Some(Discarding {
                    view: Some(view),
                    message_id,
                    ..
                }) = self.discarding.remove(&tab)
                {
                    // Back before the snapshot arrived: the page is still
                    // there, so keep it instead of reloading.
                    debug!(%tab, "discard called off: tab reopened first");
                    self.shared.awaited().remove(&message_id);
                    self.views.insert(tab, view);
                    self.cdp(
                        tab,
                        "Page.setWebLifecycleState",
                        serde_json::json!({ "state": "active" }),
                    )?;
                    return self.execute(Command::SetVisible { tab, visible });
                }
                let mut client = TabClient::new(tab, self.shared.clone());
                let mut delegate = ContentViewDelegate::new(self.style.runtime_style(), tab);
                // A reference-counted handle: the clone is the same profile.
                let mut request_context = self.request_context.clone();
                let bv = browser_view_create(
                    Some(&mut client),
                    Some(&CefString::from(url.as_str())),
                    Some(&BrowserSettings::default()),
                    None,
                    request_context.as_mut(),
                    Some(&mut delegate),
                )
                .ok_or_else(|| {
                    EngineError::Failed(tab, "browser_view_create returned null".into())
                })?;
                let mut view = View::from(&bv);
                view.set_visible(i32::from(visible));
                self.content.add_child_view(Some(&mut view));
                self.content.layout();
                self.views.insert(tab, bv);
            }
            Command::Navigate { tab, url } => {
                let frame = self
                    .browser(tab)?
                    .main_frame()
                    .ok_or(EngineError::NoView(tab))?;
                frame.load_url(Some(&CefString::from(url.as_str())));
            }
            Command::SetVisible { tab, visible } => {
                let bv = self.views.get(&tab).ok_or(EngineError::NoView(tab))?;
                View::from(bv).set_visible(i32::from(visible));
                if visible {
                    View::from(bv).request_focus();
                    self.visible_tab = Some(tab);
                } else if self.visible_tab == Some(tab) {
                    self.visible_tab = None;
                }
            }
            Command::Freeze { tab } => {
                // Collect garbage while the page can still run, then freeze.
                // Not Memory.forciblyPurgeJavaScriptMemory: spike S2 found it
                // simulates an OOM intervention and leaves the page paused for
                // good (no resume event, timers dead even once visible again).
                if let Err(e) = self.cdp(tab, "HeapProfiler.collectGarbage", serde_json::json!({}))
                {
                    debug!(%tab, error = %e, "GC before freeze failed");
                }
                self.cdp(
                    tab,
                    "Page.setWebLifecycleState",
                    serde_json::json!({ "state": "frozen" }),
                )?;
            }
            Command::Resume { tab } => {
                self.cdp(
                    tab,
                    "Page.setWebLifecycleState",
                    serde_json::json!({ "state": "active" }),
                )?;
            }
            Command::Discard { tab } => self.start_discard(tab)?,
            Command::Restore { tab, snapshot } => {
                if !self.views.contains_key(&tab) {
                    return Err(EngineError::NoView(tab));
                }
                // Applied by `TabLoad` when the page has loaded.
                self.shared.restores().insert(tab, snapshot);
            }
            Command::Close { tab } => {
                self.saved_history.remove(&tab);
                requests::drop_tab(self.shared.window, tab);
                self.remove_view(tab)?
            }
            Command::Reload { tab } => self.browser(tab)?.reload(),
            Command::GoBack { tab } => self.go(tab, true)?,
            Command::GoForward { tab } => self.go(tab, false)?,
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<EngineEvent> {
        let events =
            std::mem::take(&mut *self.shared.events.lock().unwrap_or_else(|e| e.into_inner()));
        let mut events = events;
        self.settle_discards(&mut events);
        let now = std::time::Instant::now();
        for (tab, tracker) in &self.audio {
            if let Some(audible) = tracker.lock().unwrap_or_else(|e| e.into_inner()).poll(now) {
                debug!(%tab, audible, "audible changed (quiet grace over)");
                events.push(EngineEvent::AudibleChanged { tab: *tab, audible });
            }
        }
        self.reap_closing(&events);
        for event in &events {
            if let EngineEvent::ViewCreated { tab } = event {
                // Audible detection (see audio.rs), and the edit watcher for
                // snapshots (see snapshot.rs; it needs the Page domain). They
                // stay in place across navigations of this browser.
                let calls = [
                    ("WebAudio.enable", serde_json::json!({})),
                    ("Media.enable", serde_json::json!({})),
                    ("Page.enable", serde_json::json!({})),
                    (
                        "Page.addScriptToEvaluateOnNewDocument",
                        snapshot::watch_params(),
                    ),
                ];
                for (method, params) in calls {
                    if let Err(e) = self.cdp(*tab, method, params) {
                        warn!(%tab, error = %e, "CDP {method} failed");
                    }
                }
            }
        }
        events
    }
}

// ---------------------------------------------------------------------------
// CEF handlers. One client per tab, so every callback knows its TabId without
// a browser-id lookup table.
// ---------------------------------------------------------------------------

// CDP results (fire-and-forget commands: failures only show up here) and
// events (audible detection).
// Logs that a clearing step finished.
wrap_completion_callback! {
    struct ClearDone {
        what: &'static str,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            debug!(what = self.what, "done");
        }
    }
}

wrap_delete_cookies_callback! {
    struct CookiesDeleted;

    impl DeleteCookiesCallback {
        fn on_complete(&self, num_deleted: ::std::os::raw::c_int) {
            debug!(num_deleted, "cookies deleted");
        }
    }
}

wrap_dev_tools_message_observer! {
    struct CdpObserver {
        tab: TabId,
        shared: Arc<Shared>,
        audio: Arc<Mutex<AudioTracker>>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: i32,
            success: i32,
            result: Option<&[u8]>,
        ) {
            let mut awaited = self.shared.awaited();
            if let Some(slot) = awaited.get_mut(&message_id) {
                // A reply the engine reads (a snapshot). Not logged: it holds
                // what the user typed.
                *slot = Some((success != 0, result.unwrap_or_default().to_vec()));
                drop(awaited);
                (self.shared.on_reply)(self.shared.window);
                return;
            }
            let text = result.map(String::from_utf8_lossy).unwrap_or_default();
            if success == 0 {
                warn!(tab = %self.tab, message_id, result = %text, "CDP method failed");
            } else {
                debug!(tab = %self.tab, message_id, result = %text, "CDP method ok");
            }
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            let Some(method) = method.map(|m| m.to_string()) else { return };
            if !(method.starts_with("WebAudio.") || method.starts_with("Media.")) {
                return;
            }
            let params = params
                .and_then(|p| serde_json::from_slice::<serde_json::Value>(p).ok())
                .unwrap_or_default();
            debug!(tab = %self.tab, %method, "CDP event");
            tracing::trace!(tab = %self.tab, %params, "CDP event params");
            let change = self.audio.lock().unwrap_or_else(|e| e.into_inner()).on_event(&method, &params, std::time::Instant::now());
            if let Some(audible) = change {
                debug!(tab = %self.tab, audible, "audible changed");
                self.shared.push(EngineEvent::AudibleChanged { tab: self.tab, audible });
            }
        }
    }
}

wrap_browser_view_delegate! {
    struct ContentViewDelegate {
        runtime_style: RuntimeStyle,
        tab: TabId,
    }

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            self.runtime_style
        }

        fn delegate_for_popup_browser_view(
            &self,
            _browser_view: Option<&mut BrowserView>,
            _settings: Option<&BrowserSettings>,
            _client: Option<&mut Client>,
            is_devtools: i32,
        ) -> Option<BrowserViewDelegate> {
            Some(if is_devtools != 0 {
                DevToolsViewDelegate::new()
            } else {
                PopupViewDelegate::new(self.runtime_style)
            })
        }

        // DevTools (see `CefEngine::toggle_devtools`) and popup windows (see
        // `TabLifeSpan::on_before_popup`) get windows made here, so they
        // carry Ferro's icon.
        fn on_popup_browser_view_created(
            &self,
            _browser_view: Option<&mut BrowserView>,
            popup_browser_view: Option<&mut BrowserView>,
            is_devtools: i32,
        ) -> i32 {
            let Some(popup) = popup_browser_view else { return 0 };
            open_engine_window(popup, is_devtools != 0);
            1
        }
    }
}

/// Called with each window the engine makes (DevTools), to give it the
/// app's icon.
static WINDOW_DECORATOR: std::sync::OnceLock<fn(&Window)> = std::sync::OnceLock::new();

/// A window of its own for a DevTools or popup browser view.
fn open_engine_window(view: &BrowserView, devtools: bool) {
    let mut delegate = EngineWindow::new(view.clone(), devtools);
    window_create_top_level(Some(&mut delegate));
}

wrap_window_delegate! {
    struct EngineWindow {
        view: BrowserView,
        devtools: bool,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            if self.devtools {
                Size { width: 1100, height: 760 }
            } else {
                Size { width: 600, height: 700 }
            }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else { return };
            if let Some(decorate) = WINDOW_DECORATOR.get() {
                decorate(window);
            }
            // A popup's title follows its page (PopupDisplay).
            let title = if self.devtools { "DevTools" } else { "Ferro" };
            window.set_title(Some(&CefString::from(title)));
            window.set_to_fill_layout();
            window.add_child_view(Some(&mut View::from(&self.view)));
            window.show();
            View::from(&self.view).request_focus();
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

        // What CEF does for a window holding one browser: close it first.
        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            self.view
                .browser()
                .and_then(|b| b.host())
                .map_or(1, |h| h.try_close_browser())
        }
    }
}

wrap_browser_view_delegate! {
    struct DevToolsViewDelegate {}

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::CHROME
        }
    }
}

wrap_browser_view_delegate! {
    struct PopupViewDelegate {
        runtime_style: RuntimeStyle,
    }

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            self.runtime_style
        }

        fn delegate_for_popup_browser_view(
            &self,
            _browser_view: Option<&mut BrowserView>,
            _settings: Option<&BrowserSettings>,
            _client: Option<&mut Client>,
            _is_devtools: i32,
        ) -> Option<BrowserViewDelegate> {
            Some(PopupViewDelegate::new(self.runtime_style))
        }

        // A popup opening a popup: another window.
        fn on_popup_browser_view_created(
            &self,
            _browser_view: Option<&mut BrowserView>,
            popup_browser_view: Option<&mut BrowserView>,
            _is_devtools: i32,
        ) -> i32 {
            let Some(popup) = popup_browser_view else { return 0 };
            open_engine_window(popup, false);
            1
        }
    }
}

/// A popup window opened from the tab's page: `window.open` with a size
/// (sign-in), or of a blank page. Anything else opens as a tab.
fn is_popup_window(disposition: WindowOpenDisposition, url: &str) -> bool {
    disposition == WindowOpenDisposition::NEW_POPUP || url.is_empty() || url == "about:blank"
}

/// A popup window's title: the page's title and the site it is on.
fn popup_title(title: &str, url: &str) -> String {
    let host = url.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    });
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    match (title.trim(), host) {
        (t, "") => t.to_owned(),
        ("", h) => h.to_owned(),
        (t, h) if t == h => h.to_owned(),
        (t, h) => format!("{t} \u{2014} {h}"),
    }
}

thread_local! {
    /// Open popup browsers (UI thread only), with the window of the tab
    /// that opened them: they close with that window.
    static POPUPS: std::cell::RefCell<Vec<(WindowKey, Browser)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Close the popups opened from `window`. True once none is left.
fn close_popups(window: WindowKey) -> bool {
    POPUPS.with(|p| {
        let popups = p.borrow();
        let mine: Vec<_> = popups.iter().filter(|(w, _)| *w == window).collect();
        for (_, browser) in &mine {
            if let Some(host) = browser.host() {
                host.close_browser(1);
            }
        }
        mine.is_empty()
    })
}

// A popup window's browser: blocks ads like its opener (counted on the
// opener's tab), titles its window, and closes with the opener's window.
// No history, downloads UI or permission prompts of Ferro's own: CEF's
// defaults apply.
wrap_client! {
    struct PopupClient {
        opener: TabId,
        shared: Arc<Shared>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(PopupLifeSpan::new(self.opener, self.shared.clone()))
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(PopupRequests::new(self.opener, self.shared.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(PopupDisplay::new())
        }
    }
}

wrap_life_span_handler! {
    struct PopupLifeSpan {
        opener: TabId,
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        // Popups of a popup follow the same rules as a tab's.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            if user_gesture == 0 {
                return 1;
            }
            if is_popup_window(target_disposition, &url) {
                if let Some(client) = client {
                    *client = Some(PopupClient::new(self.opener, self.shared.clone()));
                    return 0;
                }
            } else if is_web_url(&url) {
                let background = target_disposition == WindowOpenDisposition::NEW_BACKGROUND_TAB;
                self.shared.push(EngineEvent::OpenRequested { opener: self.opener, url, background });
            }
            1
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                POPUPS.with(|p| p.borrow_mut().push((self.shared.window, browser.clone())));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(id) = browser.map(|b| b.identifier()) else { return };
            POPUPS.with(|p| p.borrow_mut().retain(|(_, b)| b.identifier() != id));
        }
    }
}

wrap_request_handler! {
    struct PopupRequests {
        opener: TabId,
        shared: Arc<Shared>,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            let privacy = self.shared.privacy.clone()?;
            Some(Shields::new(self.opener, self.shared.clone(), privacy))
        }
    }
}

wrap_display_handler! {
    struct PopupDisplay {}

    impl DisplayHandler {
        // With no address bar, the title names the site: a sign-in popup
        // shows whose page it is.
        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            let Some(browser) = browser else { return };
            let url = browser.main_frame().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            let title = title.map(|t| t.to_string()).unwrap_or_default();
            let window = browser_view_get_for_browser(Some(browser)).and_then(|bv| View::from(&bv).window());
            if let Some(window) = window {
                window.set_title(Some(&CefString::from(popup_title(&title, &url).as_str())));
            }
        }
    }
}

wrap_client! {
    struct DevToolsClient {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(DevToolsLifeSpan::new(self.tab, self.shared.clone()))
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(TabKeys::new(self.shared.clone()))
        }
    }
}

wrap_life_span_handler! {
    struct DevToolsLifeSpan {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.shared.push(EngineEvent::DevToolsChanged { tab: self.tab, open: true });
        }

        // DevTools has a window of its own: let the close go on to it.
        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.shared.push(EngineEvent::DevToolsChanged { tab: self.tab, open: false });
        }
    }
}

wrap_client! {
    pub struct TabClient {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(TabLifeSpan::new(self.tab, self.shared.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(TabDisplay::new(self.tab, self.shared.clone()))
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(TabRequests::new(self.tab, self.shared.clone()))
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(TabKeys::new(self.shared.clone()))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(TabLoad::new(self.tab, self.shared.clone()))
        }

        fn find_handler(&self) -> Option<FindHandler> {
            Some(TabFind::new(self.tab, self.shared.clone()))
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(requests::TabDownloads::new(self.tab, self.shared.clone()))
        }

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(requests::TabPermissions::new(self.tab, self.shared.clone()))
        }
    }
}

// Re-applies a discarded tab's snapshot once its page has loaded again.
wrap_load_handler! {
    struct TabLoad {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, is_loading: i32, _back: i32, _forward: i32) {
            self.shared.push(EngineEvent::LoadingChanged { tab: self.tab, loading: is_loading != 0 });
        }

        // ABORTED is a load that was replaced (a new address, a download),
        // not a failure.
        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            _error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            let is_main = frame.is_some_and(|f| f.is_main() != 0);
            if let (true, false, Some(url)) = (is_main, error_code == Errorcode::ABORTED, failed_url) {
                self.shared.push(EngineEvent::LoadFailed { tab: self.tab, url: url.to_string() });
            }
        }

        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, http_status_code: i32) {
            let Some(frame) = frame else { return };
            if frame.is_main() == 0 || http_status_code >= 400 {
                return;
            }
            let url = CefString::from(&frame.url()).to_string();
            let snap = {
                let mut restores = self.shared.restores();
                match restores.get(&self.tab) {
                    Some(s) if s.url == url => restores.remove(&self.tab),
                    // Another page (a redirect, say): keep the snapshot for
                    // when its own page loads, or for the next discard.
                    _ => None,
                }
            };
            let Some(snap) = snap else { return };
            match snapshot::restore_script(&snap) {
                Some(js) => {
                    frame.execute_java_script(Some(&CefString::from(js.as_str())), None, 0);
                    debug!(tab = %self.tab, fields = snap.fields, "snapshot restored");
                }
                None => warn!(tab = %self.tab, "snapshot could not be restored"),
            }
        }
    }
}

wrap_life_span_handler! {
    struct TabLifeSpan {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        // A page asking for a new window gets one of two things. A link
        // or window.open of an address (target=_blank) becomes a Ferro tab.
        // A popup proper (window.open with a size, as sign-in popups do,
        // or of a blank page the opener then writes) opens in a small
        // window of its own: the page keeps window.opener, which sign-in
        // needs. It gets a client of its own, as the default would share
        // this tab's and land its events on this tab. Without a click
        // (user_gesture), nothing opens, as Chrome's popup blocker does.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            if user_gesture == 0 {
                debug!(tab = %self.tab, "popup without a click blocked");
            } else if is_popup_window(target_disposition, &url) {
                if let Some(client) = client {
                    *client = Some(PopupClient::new(self.tab, self.shared.clone()));
                    debug!(tab = %self.tab, "popup window allowed");
                    return 0;
                }
            } else if !is_web_url(&url) {
                debug!(tab = %self.tab, "popup to a non-web address refused");
            } else {
                let background = target_disposition == WindowOpenDisposition::NEW_BACKGROUND_TAB;
                self.shared.push(EngineEvent::OpenRequested { opener: self.tab, url, background });
            }
            1
        }

        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.shared.live.fetch_add(1, Ordering::AcqRel);
            self.shared.push(EngineEvent::ViewCreated { tab: self.tab });
        }

        // A tab's browser closing (discard, close) must not close the window:
        // returning 0 sends the close on to the top-level window (spike S1 hit
        // this as a re-entrant can_close during discard). During shutdown we
        // want exactly that, and only then does try_close_browser report ready.
        fn do_close(&self, _browser: Option<&mut Browser>) -> i32 {
            debug!(tab = %self.tab, "tab browser do_close");
            i32::from(!self.shared.shutting_down.load(Ordering::Acquire))
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            {
                let mut fullscreen = self.shared.fullscreen.lock().unwrap_or_else(|e| e.into_inner());
                if *fullscreen == Some(self.tab) {
                    *fullscreen = None;
                }
            }
            let live = self.shared.live.fetch_sub(1, Ordering::AcqRel) - 1;
            debug!(tab = %self.tab, live, "tab browser closed");
            self.shared.push(EngineEvent::ViewClosed { tab: self.tab });
        }
    }
}

/// Client for the browser UI (sidebar) view: only counts it in `live`.
pub fn ui_client(shared: Arc<Shared>) -> Client {
    UiClient::new(shared)
}

wrap_client! {
    struct UiClient {
        shared: Arc<Shared>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(UiLifeSpan::new(self.shared.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(UiDisplay::new(self.shared.clone()))
        }

        // Browser shortcuts work while focus is in our own UI too.
        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(TabKeys::new(self.shared.clone()))
        }
    }
}

/// Prefix of UI → core messages. The UI page writes `console.debug(prefix + json)`.
/// Interim channel (no renderer-side code needed): only the UI view's own client
/// listens, so web content in tabs cannot send these. To be replaced by a
/// CefMessageRouter-style IPC once the helper process carries Rust code.
pub const UI_MESSAGE_PREFIX: &str = "rb-ui:";

wrap_display_handler! {
    struct UiDisplay {
        shared: Arc<Shared>,
    }

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: i32,
        ) -> i32 {
            let Some(message) = message.map(|m| m.to_string()) else { return 0 };
            match message.strip_prefix(UI_MESSAGE_PREFIX) {
                Some(body) => {
                    (self.shared.on_ui_message)(self.shared.window, body);
                    1 // handled: keep it out of the log
                }
                None => 0,
            }
        }
    }
}

wrap_life_span_handler! {
    struct UiLifeSpan {
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.shared.live.fetch_add(1, Ordering::AcqRel);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.shared.live.fetch_sub(1, Ordering::AcqRel);
        }

        // The UI opens its other views as child windows of the sidebar, so
        // they share its renderer process instead of one process each. Only
        // blank windows with a Ferro name are allowed; anything else a UI
        // page tries to open is refused.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            let name = target_frame_name.map(|n| n.to_string()).unwrap_or_default();
            debug!(%name, "UI popup requested");
            if is_ui_popup(&url, &name) {
                self.shared
                    .ui_popups
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(name);
                0
            } else {
                warn!("UI page tried to open a window; refused");
                1
            }
        }
    }
}

/// An address a page may open in a new tab.
fn is_web_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Window names the UI uses for its child views.
pub const UI_POPUP_PREFIX: &str = "ferro-";

/// A window the UI may open: blank, with a Ferro name.
fn is_ui_popup(url: &str, name: &str) -> bool {
    (url.is_empty() || url == "about:blank")
        && name.len() > UI_POPUP_PREFIX.len()
        && name.starts_with(UI_POPUP_PREFIX)
        && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

wrap_display_handler! {
    struct TabDisplay {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            let is_main = frame.map(|f| f.is_main() != 0).unwrap_or(false);
            if let (true, Some(url)) = (is_main, url) {
                self.shared.push(EngineEvent::UrlChanged { tab: self.tab, url: url.to_string() });
            }
        }

        // The shell fills the window with the page while it is fullscreen.
        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: i32) {
            {
                let mut current = self.shared.fullscreen.lock().unwrap_or_else(|e| e.into_inner());
                if fullscreen != 0 {
                    *current = Some(self.tab);
                } else if *current == Some(self.tab) {
                    *current = None;
                }
            }
            (self.shared.on_reply)(self.shared.window);
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.shared.push(EngineEvent::TitleChanged { tab: self.tab, title: title.to_string() });
            }
        }

        fn on_favicon_urlchange(&self, browser: Option<&mut Browser>, icon_urls: Option<&mut CefStringList>) {
            let page_url = browser
                .and_then(|b| b.main_frame())
                .map(|f| CefString::from(&f.url()).to_string())
                .unwrap_or_default();
            // A borrowed view of CEF's list: it is read, not freed. (`clone`
            // would give an empty copy.)
            let declared: Vec<String> = icon_urls
                .map(|l| {
                    let raw: *mut sys::_cef_string_list_t = l.into();
                    CefStringList::from(raw).into_iter().collect()
                })
                .unwrap_or_default();
            if !rb_core::url::is_web(&page_url) {
                return;
            }
            let icon_urls = icon_candidates(&page_url, declared);
            self.shared
                .icon_urls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(IconUrl { tab: self.tab, page_url, icon_urls });
            (self.shared.on_reply)(self.shared.window);
        }
    }
}

wrap_request_handler! {
    struct TabRequests {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            // A new top-level page starts a fresh shields count.
            if is_navigation != 0 && frame.is_some_and(|f| f.is_main() != 0) {
                self.shared.blocked_map().insert(self.tab, 0);
            }
            let privacy = self.shared.privacy.clone()?;
            Some(Shields::new(self.tab, self.shared.clone(), privacy))
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            status: TerminationStatus,
            error_code: i32,
            _error_string: Option<&CefString>,
        ) {
            let reason = if status == TerminationStatus::PROCESS_CRASHED {
                RendererGoneReason::Crashed
            } else if status == TerminationStatus::PROCESS_WAS_KILLED {
                RendererGoneReason::Killed
            } else if status == TerminationStatus::PROCESS_OOM || status == TerminationStatus::EVICTED_FOR_MEMORY {
                RendererGoneReason::OutOfMemory
            } else {
                RendererGoneReason::Other
            };
            warn!(tab = %self.tab, ?reason, error_code, "renderer terminated");
            self.shared.push(EngineEvent::RendererGone { tab: self.tab, reason });
        }
    }
}

// Network-level blocking. Runs on CEF's IO thread for every subresource, so it
// only reads the privacy engine's current snapshot (no waiting on updates).
wrap_resource_request_handler! {
    struct Shields {
        tab: TabId,
        shared: Arc<Shared>,
        privacy: Arc<PrivacyEngine>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CONTINUE };
            let url = CefString::from(&request.url()).to_string();
            // The top-level site; fall back to the requesting frame's URL.
            let mut source = CefString::from(&request.first_party_for_cookies()).to_string();
            if source.is_empty() {
                source = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            }
            match self.privacy.decide(&url, &source, resource_type(request.resource_type())) {
                Decision::Allow => ReturnValue::CONTINUE,
                // TODO: serve redirect resources (no-op scripts) by rewriting the request URL.
                Decision::Block => {
                    *self.shared.blocked_map().entry(self.tab).or_insert(0) += 1;
                    ReturnValue::CANCEL
                }
            }
        }
    }
}

fn resource_type(t: cef::ResourceType) -> Rt {
    use cef::ResourceType as C;
    if t == C::MAIN_FRAME {
        Rt::Document
    } else if t == C::SUB_FRAME {
        Rt::Subdocument
    } else if t == C::STYLESHEET {
        Rt::Stylesheet
    } else if t == C::SCRIPT || t == C::WORKER || t == C::SHARED_WORKER {
        Rt::Script
    } else if t == C::IMAGE || t == C::FAVICON {
        Rt::Image
    } else if t == C::FONT_RESOURCE {
        Rt::Font
    } else if t == C::MEDIA {
        Rt::Media
    } else if t == C::XHR {
        Rt::Xhr
    } else if t == C::PING {
        Rt::Ping
    } else {
        Rt::Other
    }
}

/// Icons are fetched from the web, or read from a `data:` URL.
fn is_icon_url(url: &str) -> bool {
    rb_core::url::is_web(url) || url.starts_with("data:image/")
}

/// Where to look for a page's icon, best first: the icons it declares
/// (SVG last: Chromium may not draw one at icon size), then the site's
/// `/favicon.ico`, which most sites serve without declaring it.
fn icon_candidates(page_url: &str, declared: Vec<String>) -> Vec<String> {
    let (mut raster, svg): (Vec<String>, Vec<String>) = declared
        .into_iter()
        .filter(|u| is_icon_url(u))
        .partition(|u| {
            !u.split(['?', '#'])
                .next()
                .unwrap_or(u)
                .to_ascii_lowercase()
                .ends_with(".svg")
        });
    raster.extend(svg);
    if let Some((scheme, rest)) = page_url.split_once("://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        let ico = format!("{scheme}://{host}/favicon.ico");
        if !host.is_empty() && !raster.contains(&ico) {
            raster.push(ico);
        }
    }
    raster.truncate(4);
    raster
}

/// Fetch the first of `urls` that gives an image, for `page_url`; the
/// callback keeps the rest to try if this one fails.
fn download_icon(host: BrowserHost, page_url: String, mut urls: Vec<String>, shared: Arc<Shared>) {
    if urls.is_empty() {
        return debug!("no site icon");
    }
    let url = urls.remove(0);
    let mut callback = IconDownload::new(page_url, urls, host.clone(), shared);
    host.download_image(
        Some(&CefString::from(url.as_str())),
        1,
        ICON_PIXELS,
        0,
        Some(&mut callback),
    );
}

wrap_download_image_callback! {
    struct IconDownload {
        page_url: String,
        rest: Vec<String>,
        host: BrowserHost,
        shared: Arc<Shared>,
    }

    impl DownloadImageCallback {
        // On the UI thread.
        fn on_download_image_finished(&self, _image_url: Option<&CefString>, _status: i32, image: Option<&mut Image>) {
            // CEF returns nothing without somewhere to put the size.
            let (mut width, mut height) = (0, 0);
            let Some(png) = image.and_then(|i| i.as_png(1.0, 1, Some(&mut width), Some(&mut height))) else {
                let (host, shared) = (self.host.clone(), self.shared.clone());
                return download_icon(host, self.page_url.clone(), self.rest.clone(), shared);
            };
            let mut bytes = vec![0; png.size()];
            let read = png.data(Some(&mut bytes), 0);
            bytes.truncate(read);
            self.shared
                .icons
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(FetchedIcon { page_url: self.page_url.clone(), png: bytes });
            (self.shared.on_reply)(self.shared.window);
        }
    }
}

wrap_find_handler! {
    struct TabFind {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl FindHandler {
        // On the UI thread, several times per search as matches are counted.
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: i32,
            count: i32,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: i32,
            _final_update: i32,
        ) {
            let result = FindResult {
                count: u32::try_from(count).unwrap_or(0),
                active: u32::try_from(active_match_ordinal).unwrap_or(0),
            };
            self.shared.found().insert(self.tab, result);
            (self.shared.on_reply)(self.shared.window);
        }
    }
}

/// Chromium's zoom level (0 = 100%, each step ×1.2) in whole percent.
fn zoom_level_percent(level: f64) -> u32 {
    let percent = (1.2f64.powf(level) * 100.0).round();
    if percent.is_finite() && percent >= 1.0 {
        percent as u32
    } else {
        100
    }
}

wrap_keyboard_handler! {
    struct TabKeys {
        shared: Arc<Shared>,
    }

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: OsKeyEvent<'_>,
            _is_keyboard_shortcut: Option<&mut i32>,
        ) -> i32 {
            let Some(event) = event else { return 0 };
            if event.type_ != KeyEventType::RAWKEYDOWN {
                return 0;
            }
            // Esc leaves fullscreen, as in other browsers; the page does not see it.
            const ESCAPE: i32 = 0x1B;
            if event.windows_key_code == ESCAPE {
                if let Some(host) = browser.and_then(|b| b.host()).filter(|h| h.is_fullscreen() != 0) {
                    host.exit_fullscreen(1);
                    return 1;
                }
            }
            match shortcut_for(event.modifiers, event.windows_key_code) {
                Some(s) => {
                    (self.shared.on_shortcut)(self.shared.window, s);
                    1
                }
                None => 0,
            }
        }
    }
}

/// Chromium's history for a browser: its entries' URLs and the current
/// index. CEF calls the visitor synchronously on the UI thread.
fn live_history(host: &BrowserHost) -> Option<(Vec<String>, usize)> {
    let out = Arc::new(Mutex::new((Vec::new(), None)));
    let mut visitor = HistoryVisitor::new(out.clone());
    host.navigation_entries(Some(&mut visitor), 0);
    let (entries, current) = std::mem::take(&mut *out.lock().unwrap_or_else(|e| e.into_inner()));
    Some((entries, current?))
}

type VisitedHistory = (Vec<String>, Option<usize>);

wrap_navigation_entry_visitor! {
    struct HistoryVisitor {
        out: Arc<Mutex<VisitedHistory>>,
    }

    impl NavigationEntryVisitor {
        fn visit(&self, entry: Option<&mut NavigationEntry>, current: i32, index: i32, _total: i32) -> i32 {
            let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
            let url = entry.map(|e| CefString::from(&e.url()).to_string()).unwrap_or_default();
            if current != 0 {
                out.1 = usize::try_from(index).ok();
            }
            out.0.push(url);
            1
        }
    }
}

/// The native key event CEF passes alongside its own, which differs per OS.
#[cfg(target_os = "linux")]
type OsKeyEvent<'a> = Option<&'a mut cef::sys::XEvent>;
#[cfg(target_os = "windows")]
type OsKeyEvent<'a> = Option<&'a mut cef::sys::MSG>;
#[cfg(target_os = "macos")]
type OsKeyEvent<'a> = *mut u8;

/// Map a key press to a shortcut. Pure, so it is unit-tested without CEF.
pub fn shortcut_for(modifiers: u32, key_code: i32) -> Option<Shortcut> {
    let ctrl = modifiers & EVENTFLAG_CONTROL_DOWN != 0;
    let shift = modifiers & EVENTFLAG_SHIFT_DOWN != 0;
    let alt = modifiers & EVENTFLAG_ALT_DOWN != 0;
    if !ctrl && !alt {
        match (key_code, shift) {
            (0x7B, false) => return Some(Shortcut::DevTools), // F12
            (0x72, false) => return Some(Shortcut::FindNext), // F3
            (0x72, true) => return Some(Shortcut::FindPrevious),
            _ => {}
        }
    }
    if alt && !ctrl && !shift {
        return match key_code {
            0x25 => Some(Shortcut::Back),    // Left
            0x27 => Some(Shortcut::Forward), // Right
            _ => None,
        };
    }
    // Ctrl+Alt is AltGr on many keyboards: that is typing, not a shortcut.
    if !ctrl || alt {
        return None;
    }
    // Windows virtual-key codes, which CEF reports on every platform.
    match (key_code, shift) {
        (0x54, false) => Some(Shortcut::NewTab),   // T
        (0x54, true) => Some(Shortcut::ReopenTab), // Shift+T
        (0x46, false) => Some(Shortcut::Find),     // F
        (0x47, false) => Some(Shortcut::FindNext), // G
        (0x47, true) => Some(Shortcut::FindPrevious),
        (0x50, false) => Some(Shortcut::Print), // P
        // = and + share a key (Shift or not); the keypad has its own.
        (0xBB | 0x6B, _) => Some(Shortcut::Zoom(Zoom::In)),
        (0xBD | 0x6D, false) => Some(Shortcut::Zoom(Zoom::Out)),
        (0x30 | 0x60, false) => Some(Shortcut::Zoom(Zoom::Reset)),
        (0x57, false) => Some(Shortcut::CloseTab), // W
        (0x09, false) => Some(Shortcut::NextTab),  // Tab
        (0x09, true) => Some(Shortcut::PreviousTab),
        (0x52, false) => Some(Shortcut::Reload),       // R
        (0x53, true) => Some(Shortcut::SleepOthers),   // Shift+S
        (0x4C, false) => Some(Shortcut::FocusAddress), // L
        (0x49, true) => Some(Shortcut::DevTools),      // Shift+I
        (0x4B, false) => Some(Shortcut::CommandBar),   // K
        (0x4E, true) => Some(Shortcut::NewPrivateWindow), // Shift+N
        (0x4A, false) => Some(Shortcut::Downloads),    // J
        (0x44, false) => Some(Shortcut::Bookmark),     // D
        (0x48, false) => Some(Shortcut::History),      // H
        (0x4F, true) => Some(Shortcut::Bookmarks),     // Shift+O
        (0xBC, false) => Some(Shortcut::Settings),     // , (VK_OEM_COMMA)
        (0x21, true) => Some(Shortcut::MoveTabUp),     // Shift+PageUp
        (0x22, true) => Some(Shortcut::MoveTabDown),   // Shift+PageDown
        (0x39, false) => Some(Shortcut::Workspace(None)), // 9
        (0x31..=0x38, false) => Some(Shortcut::Workspace(Some((key_code - 0x31) as u8))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_tried_raster_first_then_favicon_ico() {
        let got = icon_candidates(
            "https://www.rust-lang.org/learn",
            vec![
                "https://www.rust-lang.org/static/images/favicon.svg?v=2".into(),
                "javascript:alert(1)".into(),
                "https://www.rust-lang.org/static/images/favicon-32x32.png".into(),
            ],
        );
        assert_eq!(
            got,
            [
                "https://www.rust-lang.org/static/images/favicon-32x32.png",
                "https://www.rust-lang.org/static/images/favicon.svg?v=2",
                "https://www.rust-lang.org/favicon.ico",
            ]
        );
        assert_eq!(
            icon_candidates("https://a.example/", vec![]),
            ["https://a.example/favicon.ico"]
        );
    }

    #[test]
    fn popup_titles_name_the_site() {
        assert_eq!(
            popup_title("Sign in", "https://accounts.example/o/auth?x=1"),
            "Sign in \u{2014} accounts.example"
        );
        assert_eq!(
            popup_title("", "https://user@evil.example/"),
            "evil.example"
        );
        assert_eq!(popup_title("about:blank", "about:blank"), "about:blank");
    }

    #[test]
    fn command_bar_shortcut() {
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x4B),
            Some(Shortcut::CommandBar)
        );
        assert_eq!(shortcut_for(0, 0x4B), None, "plain K is typing");
    }

    #[test]
    fn everyday_shortcuts() {
        let ctrl = EVENTFLAG_CONTROL_DOWN;
        let shift = EVENTFLAG_SHIFT_DOWN;
        assert_eq!(shortcut_for(ctrl, 0x46), Some(Shortcut::Find));
        assert_eq!(shortcut_for(0, 0x72), Some(Shortcut::FindNext));
        assert_eq!(shortcut_for(shift, 0x72), Some(Shortcut::FindPrevious));
        assert_eq!(
            shortcut_for(ctrl | shift, 0x47),
            Some(Shortcut::FindPrevious)
        );
        assert_eq!(shortcut_for(ctrl, 0xBB), Some(Shortcut::Zoom(Zoom::In)));
        assert_eq!(
            shortcut_for(ctrl | shift, 0xBB),
            Some(Shortcut::Zoom(Zoom::In)),
            "Ctrl++"
        );
        assert_eq!(shortcut_for(ctrl, 0x6D), Some(Shortcut::Zoom(Zoom::Out)));
        assert_eq!(shortcut_for(ctrl, 0x30), Some(Shortcut::Zoom(Zoom::Reset)));
        assert_eq!(shortcut_for(ctrl | shift, 0x54), Some(Shortcut::ReopenTab));
        assert_eq!(shortcut_for(ctrl, 0x50), Some(Shortcut::Print));
        assert_eq!(shortcut_for(0, 0x46), None, "plain F is typing");
        assert_eq!(shortcut_for(ctrl | EVENTFLAG_ALT_DOWN, 0x72), None);
    }

    #[test]
    fn zoom_percent() {
        assert_eq!(zoom_level_percent(0.0), 100);
        assert_eq!(zoom_level_percent(1.0), 120);
        assert_eq!(zoom_level_percent(-1.0), 83);
        assert_eq!(zoom_level_percent(f64::NAN), 100);
    }

    #[test]
    fn settings_shortcut() {
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0xBC),
            Some(Shortcut::Settings)
        );
        assert_eq!(shortcut_for(0, 0xBC), None, "a plain comma is typing");
    }

    #[test]
    fn shortcuts() {
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x54),
            Some(Shortcut::NewTab)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN | EVENTFLAG_SHIFT_DOWN, 0x09),
            Some(Shortcut::PreviousTab)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x4C),
            Some(Shortcut::FocusAddress)
        );
        assert_eq!(shortcut_for(0, 0x7B), Some(Shortcut::DevTools));
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN | EVENTFLAG_SHIFT_DOWN, 0x49),
            Some(Shortcut::DevTools)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN | EVENTFLAG_SHIFT_DOWN, 0x4E),
            Some(Shortcut::NewPrivateWindow)
        );
        assert_eq!(shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x4E), None);
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x4A),
            Some(Shortcut::Downloads)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x44),
            Some(Shortcut::Bookmark)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x48),
            Some(Shortcut::History)
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN | EVENTFLAG_SHIFT_DOWN, 0x4F),
            Some(Shortcut::Bookmarks)
        );
        assert_eq!(shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x4F), None, "Ctrl+O");
        assert_eq!(shortcut_for(0, 0x54), None);
        assert_eq!(shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x41), None);
    }

    #[test]
    fn pages_may_open_only_web_addresses() {
        assert!(is_web_url("https://example.com/"));
        assert!(is_web_url("HTTP://example.com/"));
        assert!(!is_web_url("javascript:alert(1)"));
        assert!(!is_web_url("file:///C:/Windows/win.ini"));
        assert!(!is_web_url("about:blank"));
        assert!(!is_web_url("data:text/html,hi"));
        assert!(!is_web_url("ht\u{e9}tps://x"));
    }

    #[test]
    fn ui_may_open_only_blank_ferro_windows() {
        assert!(is_ui_popup("", "ferro-toolbar"));
        assert!(is_ui_popup("about:blank", "ferro-palette"));
        assert!(!is_ui_popup("https://evil.test/", "ferro-toolbar"));
        assert!(!is_ui_popup("", "toolbar"));
        assert!(!is_ui_popup("", "ferro-"));
        assert!(!is_ui_popup("", "ferro-X"));
    }

    #[test]
    fn tab_workspace_and_history_shortcuts() {
        let cs = EVENTFLAG_CONTROL_DOWN | EVENTFLAG_SHIFT_DOWN;
        assert_eq!(shortcut_for(cs, 0x21), Some(Shortcut::MoveTabUp));
        assert_eq!(shortcut_for(cs, 0x22), Some(Shortcut::MoveTabDown));
        assert_eq!(shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x22), None);
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x31),
            Some(Shortcut::Workspace(Some(0)))
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x38),
            Some(Shortcut::Workspace(Some(7)))
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x39),
            Some(Shortcut::Workspace(None))
        );
        assert_eq!(
            shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x30),
            Some(Shortcut::Zoom(Zoom::Reset)),
            "Ctrl+0 is not a workspace"
        );
        let altgr = EVENTFLAG_CONTROL_DOWN | EVENTFLAG_ALT_DOWN;
        assert_eq!(shortcut_for(altgr, 0x31), None, "AltGr+1 types a character");
        assert_eq!(shortcut_for(EVENTFLAG_ALT_DOWN, 0x25), Some(Shortcut::Back));
        assert_eq!(
            shortcut_for(EVENTFLAG_ALT_DOWN, 0x27),
            Some(Shortcut::Forward)
        );
        assert_eq!(shortcut_for(0, 0x25), None, "plain arrows move the caret");
        assert_eq!(shortcut_for(altgr, 0x25), None);
    }
}
