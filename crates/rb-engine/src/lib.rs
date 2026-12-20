//! The engine boundary.
//!
//! The core talks to a rendering engine only through [`Engine`]: it sends
//! [`Command`]s and receives [`EngineEvent`]s. No CEF (or Servo) type crosses
//! this line, so the engine adapter can change from prebuilt CEF to patched
//! CEF to a fork (ADR 0001) without touching policy code.
//!
//! Engines are callback-driven and thread-affine (CEF objects live on its UI
//! thread), so `Engine` is deliberately not `Send`: the coordinator that owns
//! it runs on the engine's UI thread.

use rb_core::{PageSnapshot, TabId};

pub mod mock;

/// Something the core asks the engine to do to a tab's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Create a view and start loading `url`.
    CreateView {
        tab: TabId,
        url: String,
        visible: bool,
    },
    Navigate {
        tab: TabId,
        url: String,
    },
    SetVisible {
        tab: TabId,
        visible: bool,
    },
    /// Freeze the page (no JS tasks run) and ask the engine to purge what it can.
    Freeze {
        tab: TabId,
    },
    /// Unfreeze a frozen page.
    Resume {
        tab: TabId,
    },
    /// Release the view and its renderer. The engine first takes a
    /// [`PageSnapshot`] and reports it (`EngineEvent::Snapshot`); if it cannot,
    /// it keeps the page and reports `EngineEvent::DiscardAborted`.
    Discard {
        tab: TabId,
    },
    /// Re-apply a snapshot to the tab's view once its page has loaded. Sent
    /// right after `CreateView` when restoring a discarded tab.
    Restore {
        tab: TabId,
        snapshot: PageSnapshot,
    },
    /// The tab was closed by the user.
    Close {
        tab: TabId,
    },
    Reload {
        tab: TabId,
    },
    GoBack {
        tab: TabId,
    },
    GoForward {
        tab: TabId,
    },
}

impl Command {
    pub fn tab(&self) -> TabId {
        match self {
            Command::CreateView { tab, .. }
            | Command::Navigate { tab, .. }
            | Command::SetVisible { tab, .. }
            | Command::Freeze { tab }
            | Command::Resume { tab }
            | Command::Discard { tab }
            | Command::Restore { tab, .. }
            | Command::Close { tab }
            | Command::Reload { tab }
            | Command::GoBack { tab }
            | Command::GoForward { tab } => *tab,
        }
    }
}

/// Why a renderer went away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererGoneReason {
    Crashed,
    Killed,
    OutOfMemory,
    Other,
}

/// Something the engine reports back to the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    ViewCreated {
        tab: TabId,
    },
    UrlChanged {
        tab: TabId,
        url: String,
    },
    TitleChanged {
        tab: TabId,
        title: String,
    },
    /// A page load started or finished (failed loads finish too).
    LoadingChanged {
        tab: TabId,
        loading: bool,
    },
    /// The page at `url` could not be loaded: the tab shows an error page
    /// for it.
    LoadFailed {
        tab: TabId,
        url: String,
    },
    AudibleChanged {
        tab: TabId,
        audible: bool,
    },
    RendererGone {
        tab: TabId,
        reason: RendererGoneReason,
    },
    /// The view finished closing (after `Discard` or `Close`).
    ViewClosed {
        tab: TabId,
    },
    /// The page's state, taken while discarding the tab.
    Snapshot {
        tab: TabId,
        snapshot: PageSnapshot,
    },
    /// A discard was called off because the page's state could not be saved.
    /// The page is still loaded, unfrozen and hidden.
    DiscardAborted {
        tab: TabId,
    },
    /// DevTools opened or closed for the tab.
    DevToolsChanged {
        tab: TabId,
        open: bool,
    },
    /// The page in `opener` asked for a new window or tab (a target=_blank
    /// link, window.open). The engine refuses the window itself: the core
    /// opens `url` as a tab next to the opener, shown unless `background`.
    OpenRequested {
        opener: TabId,
        url: String,
        background: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("no view for {0}")]
    NoView(TabId),
    #[error("view for {0} already exists")]
    ViewExists(TabId),
    #[error("{0}: engine call failed: {1}")]
    Failed(TabId, String),
}

/// A rendering engine as the core sees it.
pub trait Engine {
    /// Carry out a command. Returns once the command is *issued*; results
    /// arrive later as events. Implementations must not block on the page.
    fn execute(&mut self, cmd: Command) -> Result<(), EngineError>;

    /// Events produced since the last call, in order.
    fn drain_events(&mut self) -> Vec<EngineEvent>;
}
