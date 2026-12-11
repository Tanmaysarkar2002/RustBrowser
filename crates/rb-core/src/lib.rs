//! Shared identifiers and primitive types used across the browser core.
//!
//! Everything here is plain data: no I/O, no engine types. That keeps policy
//! crates deterministic and testable with simulated time.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Add;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $prefix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    };
}

id_type!(
    /// A browser tab. Stable for the life of the tab, across freeze/discard/restore.
    TabId,
    "tab-"
);
id_type!(
    /// A workspace: an independent set of tabs and groups.
    WorkspaceId,
    "ws-"
);
id_type!(
    /// A named tab group inside a workspace.
    GroupId,
    "grp-"
);

/// Hands out unique ids. Not thread-safe by design: id allocation belongs to
/// the single owner of the tab model.
#[derive(Debug, Default, Clone)]
pub struct IdGen {
    last: u64,
}

impl IdGen {
    /// Start allocating after `last_used` (e.g. when restoring a session).
    pub fn starting_after(last_used: u64) -> Self {
        Self { last: last_used }
    }

    /// The next unused raw id. The first id from a default `IdGen` is 1.
    pub fn next_raw(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
}

/// Monotonic milliseconds since an arbitrary epoch (normally browser start).
///
/// Policy code takes `Millis` instead of reading a clock so it can be tested
/// and replayed deterministically.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Millis(pub u64);

impl Millis {
    pub const ZERO: Millis = Millis(0);

    pub const fn from_secs(secs: u64) -> Self {
        Self(secs * 1_000)
    }

    pub const fn from_mins(mins: u64) -> Self {
        Self(mins * 60_000)
    }

    /// `self - earlier`, clamped at zero.
    pub const fn since(self, earlier: Millis) -> Millis {
        Millis(self.0.saturating_sub(earlier.0))
    }

    /// Scale a duration by a factor in `[0, ∞)`. Used to shorten timeouts under pressure.
    pub fn scaled(self, factor: f64) -> Millis {
        debug_assert!(factor >= 0.0);
        Millis((self.0 as f64 * factor).round() as u64)
    }
}

impl Add for Millis {
    type Output = Millis;
    fn add(self, rhs: Millis) -> Millis {
        Millis(self.0.saturating_add(rhs.0))
    }
}

impl fmt::Display for Millis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0 / 1_000;
        write!(f, "{}m{:02}s", secs / 60, secs % 60)
    }
}

/// Lifecycle state of a tab. See `docs/adr/0004-freeze-before-discard.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TabState {
    /// Restored from a session but never loaded in this run. Costs no renderer memory.
    Unloaded,
    /// The visible, focused tab of its window.
    Active,
    /// Loaded but not visible. The engine already throttles timers.
    Hidden,
    /// Loaded, renderer kept alive, page frozen (no JS tasks run). Resumes instantly.
    Frozen,
    /// Renderer released; only our snapshot remains. Restoring reloads the page.
    Discarded,
}

impl TabState {
    /// True when the tab holds renderer memory.
    pub const fn is_loaded(self) -> bool {
        matches!(self, TabState::Active | TabState::Hidden | TabState::Frozen)
    }
}

/// System memory pressure, from OS signals or our own budget.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Pressure {
    #[default]
    Normal,
    Moderate,
    Critical,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millis_since_saturates() {
        assert_eq!(Millis(5).since(Millis(10)), Millis::ZERO);
        assert_eq!(
            Millis::from_mins(2).since(Millis::from_secs(30)),
            Millis::from_secs(90)
        );
    }

    #[test]
    fn id_gen_is_monotonic() {
        let mut g = IdGen::starting_after(41);
        assert_eq!(g.next_raw(), 42);
        assert_eq!(g.next_raw(), 43);
    }

    #[test]
    fn loaded_states() {
        assert!(TabState::Frozen.is_loaded());
        assert!(!TabState::Discarded.is_loaded());
        assert!(!TabState::Unloaded.is_loaded());
    }
}

/// What a tab's page held when it was discarded, so restoring it brings the
/// user's work back: edited form fields and the scroll position.
///
/// The engine writes and reads `data`; the core only stores it. It can hold
/// whatever the user typed, so it is never logged (see the `Debug` impl) and
/// is written to disk only encrypted (ADR 0009).
#[derive(Clone, PartialEq, Eq)]
pub struct PageSnapshot {
    /// The page the snapshot belongs to. It is only restored into this URL.
    pub url: String,
    /// Edited fields captured.
    pub fields: usize,
    /// Engine-specific serialized state.
    pub data: String,
}

impl fmt::Debug for PageSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageSnapshot")
            .field("url", &self.url)
            .field("fields", &self.fields)
            .field("data", &format_args!("<{} bytes>", self.data.len()))
            .finish()
    }
}
