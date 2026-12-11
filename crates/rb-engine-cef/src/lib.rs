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

use audio::AudioTracker;
use cef::*;
use rb_core::TabId;
use rb_engine::{Command, Engine, EngineError, EngineEvent, RendererGoneReason};
use rb_privacy::{Decision, PrivacyEngine, ResourceType as Rt};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{debug, warn};

/// `cef_event_flags_t` bits (stable across CEF versions).
const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;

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
}

/// State shared with handlers that may run on any CEF thread.
pub struct Shared {
    events: Mutex<Vec<EngineEvent>>,
    privacy: Option<Arc<PrivacyEngine>>,
    /// Called on the UI thread when the user presses a browser shortcut.
    on_shortcut: fn(Shortcut),
    /// Browsers created and not yet closed (tabs and UI). Window shutdown waits
    /// for zero: CEF may still return a host for a browser that is closing.
    live: AtomicUsize,
    /// Set by `try_close_all`: from then on `do_close` lets CEF close the window.
    shutting_down: AtomicBool,
    /// Called on the UI thread with each message the browser UI page sends.
    on_ui_message: fn(&str),
    /// Requests blocked per tab since its last main-frame navigation.
    blocked: Mutex<HashMap<TabId, u32>>,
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
        privacy: Option<Arc<PrivacyEngine>>,
        on_shortcut: fn(Shortcut),
        on_ui_message: fn(&str),
    ) -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            privacy,
            on_shortcut,
            live: AtomicUsize::new(0),
            shutting_down: AtomicBool::new(false),
            on_ui_message,
            blocked: Mutex::new(HashMap::new()),
        })
    }

    /// Requests blocked in `tab` since its current page started loading.
    pub fn blocked_count(&self, tab: TabId) -> u32 {
        self.blocked_map().get(&tab).copied().unwrap_or(0)
    }

    fn blocked_map(&self) -> std::sync::MutexGuard<'_, HashMap<TabId, u32>> {
        self.blocked.lock().unwrap_or_else(|e| e.into_inner())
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
    views: HashMap<TabId, BrowserView>,
    shared: Arc<Shared>,
    style: ContentStyle,
    devtools_message_id: i32,
    /// Per-tab CDP result observers; dropping a registration unregisters it.
    cdp_observers: HashMap<TabId, Registration>,
    /// Per-tab audible state, shared with the tab's CDP observer.
    audio: HashMap<TabId, Arc<Mutex<AudioTracker>>>,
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
    pub fn new(content: Panel, shared: Arc<Shared>, style: ContentStyle) -> Self {
        Self {
            content,
            views: HashMap::new(),
            shared,
            style,
            devtools_message_id: 0,
            cdp_observers: HashMap::new(),
            audio: HashMap::new(),
        }
    }

    fn browser(&self, tab: TabId) -> Result<Browser, EngineError> {
        self.views
            .get(&tab)
            .and_then(|v| v.browser())
            .ok_or(EngineError::NoView(tab))
    }

    fn host(&self, tab: TabId) -> Result<BrowserHost, EngineError> {
        self.browser(tab)?.host().ok_or(EngineError::NoView(tab))
    }

    /// Send a CDP command to the tab over CEF's in-process DevTools channel.
    /// The reply is not awaited; a DevTools message observer will collect
    /// replies once the DevTools bridge (rb-devtools) exists.
    fn cdp(
        &mut self,
        tab: TabId,
        method: &str,
        params: &[(&str, &str)],
    ) -> Result<(), EngineError> {
        let host = self.host(tab)?;
        if let std::collections::hash_map::Entry::Vacant(slot) = self.cdp_observers.entry(tab) {
            let tracker = self.audio.entry(tab).or_default().clone();
            let mut observer = CdpObserver::new(tab, self.shared.clone(), tracker);
            if let Some(registration) = host.add_dev_tools_message_observer(Some(&mut observer)) {
                slot.insert(registration);
            }
        }
        let mut dict = dictionary_value_create()
            .ok_or_else(|| EngineError::Failed(tab, "dictionary_value_create".into()))?;
        for (k, v) in params {
            dict.set_string(Some(&CefString::from(*k)), Some(&CefString::from(*v)));
        }
        self.devtools_message_id += 1;
        let ok = host.execute_dev_tools_method(
            self.devtools_message_id,
            Some(&CefString::from(method)),
            Some(&mut dict),
        );
        if ok == 0 {
            return Err(EngineError::Failed(tab, format!("CDP {method} rejected")));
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
        for host in self
            .views
            .values()
            .filter_map(|bv| bv.browser().and_then(|b| b.host()))
        {
            all &= host.try_close_browser() != 0;
        }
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

    /// (can go back, can go forward) for a loaded tab.
    pub fn history_state(&self, tab: TabId) -> (bool, bool) {
        self.browser(tab)
            .map(|b| (b.can_go_back() != 0, b.can_go_forward() != 0))
            .unwrap_or((false, false))
    }

    pub fn view_count(&self) -> usize {
        self.views.len()
    }

    fn remove_view(&mut self, tab: TabId) -> Result<(), EngineError> {
        let bv = self.views.remove(&tab).ok_or(EngineError::NoView(tab))?;
        self.cdp_observers.remove(&tab);
        self.audio.remove(&tab);
        self.shared.blocked_map().remove(&tab);
        if let Some(host) = bv.browser().and_then(|b| b.host()) {
            // Force: skip beforeunload. The planner never discards tabs that registered one.
            host.close_browser(1);
        }
        let mut view = View::from(&bv);
        self.content.remove_child_view(Some(&mut view));
        Ok(())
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
                let mut client = TabClient::new(tab, self.shared.clone());
                let mut delegate = ContentViewDelegate::new(self.style.runtime_style());
                let bv = browser_view_create(
                    Some(&mut client),
                    Some(&CefString::from(url.as_str())),
                    Some(&BrowserSettings::default()),
                    None,
                    None,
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
                }
            }
            Command::Freeze { tab } => {
                // Collect garbage while the page can still run, then freeze.
                // Not Memory.forciblyPurgeJavaScriptMemory: spike S2 found it
                // simulates an OOM intervention and leaves the page paused for
                // good (no resume event, timers dead even once visible again).
                if let Err(e) = self.cdp(tab, "HeapProfiler.collectGarbage", &[]) {
                    debug!(%tab, error = %e, "GC before freeze failed");
                }
                self.cdp(tab, "Page.setWebLifecycleState", &[("state", "frozen")])?;
            }
            Command::Resume { tab } => {
                self.cdp(tab, "Page.setWebLifecycleState", &[("state", "active")])?
            }
            Command::Discard { tab } | Command::Close { tab } => self.remove_view(tab)?,
            Command::Reload { tab } => self.browser(tab)?.reload(),
            Command::GoBack { tab } => self.browser(tab)?.go_back(),
            Command::GoForward { tab } => self.browser(tab)?.go_forward(),
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<EngineEvent> {
        let events =
            std::mem::take(&mut *self.shared.events.lock().unwrap_or_else(|e| e.into_inner()));
        let mut events = events;
        let now = std::time::Instant::now();
        for (tab, tracker) in &self.audio {
            if let Some(audible) = tracker.lock().unwrap_or_else(|e| e.into_inner()).poll(now) {
                debug!(%tab, audible, "audible changed (quiet grace over)");
                events.push(EngineEvent::AudibleChanged { tab: *tab, audible });
            }
        }
        for event in &events {
            if let EngineEvent::ViewCreated { tab } = event {
                // Audible detection (see audio.rs). The domains stay enabled
                // across navigations of this browser.
                for domain in ["WebAudio.enable", "Media.enable"] {
                    if let Err(e) = self.cdp(*tab, domain, &[]) {
                        warn!(%tab, error = %e, "could not enable {domain}");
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
    }

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            self.runtime_style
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
    }
}

wrap_life_span_handler! {
    struct TabLifeSpan {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.shared.live.fetch_add(1, Ordering::AcqRel);
            self.shared.push(EngineEvent::ViewCreated { tab: self.tab });
        }

        // A tab's browser closing (discard, close) must not close the window:
        // returning 0 sends the close on to the top-level window (spike S1 hit
        // this as a re-entrant can_close during discard). During shutdown we
        // want exactly that, and only then does try_close_browser report ready.
        fn do_close(&self, _browser: Option<&mut Browser>) -> i32 {
            i32::from(!self.shared.shutting_down.load(Ordering::Acquire))
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.shared.live.fetch_sub(1, Ordering::AcqRel);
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
                    (self.shared.on_ui_message)(body);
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
    }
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

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.shared.push(EngineEvent::TitleChanged { tab: self.tab, title: title.to_string() });
            }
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
                Decision::Block | Decision::Redirect(_) => {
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

wrap_keyboard_handler! {
    struct TabKeys {
        shared: Arc<Shared>,
    }

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: OsKeyEvent<'_>,
            _is_keyboard_shortcut: Option<&mut i32>,
        ) -> i32 {
            let Some(event) = event else { return 0 };
            if event.type_ != KeyEventType::RAWKEYDOWN {
                return 0;
            }
            match shortcut_for(event.modifiers, event.windows_key_code) {
                Some(s) => {
                    (self.shared.on_shortcut)(s);
                    1
                }
                None => 0,
            }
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
    if !ctrl {
        return None;
    }
    // Windows virtual-key codes, which CEF reports on every platform.
    match (key_code, shift) {
        (0x54, false) => Some(Shortcut::NewTab),   // T
        (0x57, false) => Some(Shortcut::CloseTab), // W
        (0x09, false) => Some(Shortcut::NextTab),  // Tab
        (0x09, true) => Some(Shortcut::PreviousTab),
        (0x52, false) => Some(Shortcut::Reload),       // R
        (0x53, true) => Some(Shortcut::SleepOthers),   // Shift+S
        (0x4C, false) => Some(Shortcut::FocusAddress), // L
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(shortcut_for(0, 0x54), None);
        assert_eq!(shortcut_for(EVENTFLAG_CONTROL_DOWN, 0x41), None);
    }
}
