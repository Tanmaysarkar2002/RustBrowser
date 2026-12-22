//! Ferro's settings: the choices on the Settings page, kept in
//! `settings.json` next to the session.
//!
//! They hold no browsing data (that is sealed, ADR 0009), only preferences,
//! so the file is plain JSON. Without a session (`--no-session`) they last
//! for this run only. Pure: no CEF here, so it is unit-tested everywhere.

use rb_core::Millis;
use rb_lifecycle::Policy;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use tracing::warn;

/// Where address-bar and command-bar searches go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchEngine {
    #[default]
    Google,
    #[serde(rename = "duckduckgo")]
    DuckDuckGo,
    Bing,
    Brave,
    Startpage,
    Ecosia,
}

impl SearchEngine {
    pub const ALL: [SearchEngine; 6] = [
        Self::Google,
        Self::DuckDuckGo,
        Self::Bing,
        Self::Brave,
        Self::Startpage,
        Self::Ecosia,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Brave => "Brave Search",
            Self::Startpage => "Startpage",
            Self::Ecosia => "Ecosia",
        }
    }

    /// The results URL, up to the encoded query.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "https://duckduckgo.com/?q=",
            Self::Google => "https://www.google.com/search?q=",
            Self::Bing => "https://www.bing.com/search?q=",
            Self::Brave => "https://search.brave.com/search?q=",
            Self::Startpage => "https://www.startpage.com/do/search?q=",
            Self::Ecosia => "https://www.ecosia.org/search?q=",
        }
    }
}

/// How long a tab in the background stays awake before Ferro puts it to
/// sleep (freezes it). A sleeping tab keeps its place, its scroll position
/// and what was typed in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SleepAfter {
    OneMinute,
    #[default]
    FiveMinutes,
    FifteenMinutes,
    ThirtyMinutes,
    OneHour,
    /// Only when memory runs low.
    Never,
}

/// The discard time is this many times the sleep time, and at least the
/// default hour, as in `Policy::default` (5 min, then 60 min).
const DISCARD_FACTOR: u64 = 12;

impl SleepAfter {
    pub const ALL: [SleepAfter; 6] = [
        Self::OneMinute,
        Self::FiveMinutes,
        Self::FifteenMinutes,
        Self::ThirtyMinutes,
        Self::OneHour,
        Self::Never,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::OneMinute => "After 1 minute",
            Self::FiveMinutes => "After 5 minutes",
            Self::FifteenMinutes => "After 15 minutes",
            Self::ThirtyMinutes => "After 30 minutes",
            Self::OneHour => "After 1 hour",
            Self::Never => "Only when memory runs low",
        }
    }

    fn minutes(self) -> Option<u64> {
        match self {
            Self::OneMinute => Some(1),
            Self::FiveMinutes => Some(5),
            Self::FifteenMinutes => Some(15),
            Self::ThirtyMinutes => Some(30),
            Self::OneHour => Some(60),
            Self::Never => None,
        }
    }

    /// `policy` with this choice's timers. Memory pressure still puts tabs
    /// to sleep sooner (the planner scales the timers, and discards under
    /// critical pressure whatever they are).
    pub fn apply(self, policy: &Policy) -> Policy {
        let (freeze, discard) = match self.minutes() {
            Some(m) => (
                Millis::from_mins(m),
                Millis::from_mins((m * DISCARD_FACTOR).max(60)),
            ),
            // Far enough to never come, small enough to scale safely.
            None => (Millis(u64::MAX / 4), Millis(u64::MAX / 4)),
        };
        Policy {
            freeze_after: freeze,
            discard_after: discard,
            ..policy.clone()
        }
    }
}

/// Everything on the Settings page that is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Show the save dialog for each download.
    pub ask_where_to_save: bool,
    pub search_engine: SearchEngine,
    pub sleep_after: SleepAfter,
    /// Block ads and trackers (on unless turned off).
    pub ad_blocking: bool,
    /// Where the last browser window was, for the next one.
    pub window: Option<WindowPlacement>,
}

/// A window's place on screen, in screen coordinates (DIPs), and whether
/// it was maximized; `x`.. are its size before it was maximized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ask_where_to_save: false,
            search_engine: SearchEngine::default(),
            sleep_after: SleepAfter::default(),
            ad_blocking: true,
            window: None,
        }
    }
}

impl Settings {
    /// Read `path`; a missing or damaged file gives the defaults.
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!(error = %e, "ignoring a damaged settings file");
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }

    fn save(&self, path: &Path) {
        let json = serde_json::to_string_pretty(self).unwrap_or_default();
        if let Err(e) = std::fs::write(path, json) {
            warn!(error = %e, "could not save settings");
        }
    }
}

thread_local! {
    /// The settings in force, and the file they are saved to.
    static CURRENT: RefCell<(Settings, Option<PathBuf>)> = RefCell::default();
}

/// Load the settings from `path` (or the defaults, with `None`), and save
/// later changes there.
pub fn init(path: Option<PathBuf>) -> Settings {
    let settings = path.as_deref().map(Settings::load).unwrap_or_default();
    CURRENT.with(|c| *c.borrow_mut() = (settings.clone(), path));
    settings
}

pub fn get() -> Settings {
    CURRENT.with(|c| c.borrow().0.clone())
}

/// Change the settings and save them. Returns the new settings.
pub fn update(change: impl FnOnce(&mut Settings)) -> Settings {
    CURRENT.with(|c| {
        let (settings, path) = &mut *c.borrow_mut();
        change(settings);
        if let Some(path) = path {
            settings.save(path);
        }
        settings.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_what_ferro_did_before_settings() {
        let s = Settings::default();
        assert_eq!(s.search_engine.prefix(), "https://www.google.com/search?q=");
        let policy = s.sleep_after.apply(&Policy::default());
        assert_eq!(policy, Policy::default());
    }

    #[test]
    fn sleep_choices_set_both_timers() {
        let p = SleepAfter::FifteenMinutes.apply(&Policy::default());
        assert_eq!(p.freeze_after, Millis::from_mins(15));
        assert_eq!(p.discard_after, Millis::from_mins(180));
        let p = SleepAfter::OneMinute.apply(&Policy::default());
        assert_eq!(p.discard_after, Millis::from_mins(60), "at least an hour");
        let p = SleepAfter::Never.apply(&Policy::default());
        assert!(p.freeze_after > Millis::from_mins(60 * 24 * 365 * 1000));
        // Scaling under pressure must not overflow.
        assert!(p.freeze_after.scaled(0.375) < p.freeze_after);
        assert_eq!(p.keep_warm, Policy::default().keep_warm, "the rest is kept");
    }

    #[test]
    fn file_round_trips_and_tolerates_old_and_damaged_files() {
        let dir = std::env::temp_dir().join(format!("ferro-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // A file from before the Settings page: one field.
        std::fs::write(&path, r#"{"ask_where_to_save":true}"#).unwrap();
        let s = Settings::load(&path);
        assert!(s.ask_where_to_save);
        assert_eq!(s.search_engine, SearchEngine::Google);
        assert!(s.ad_blocking, "ad blocking is on unless turned off");

        init(Some(path.clone()));
        update(|s| {
            s.search_engine = SearchEngine::Brave;
            s.sleep_after = SleepAfter::Never;
        });
        let back = Settings::load(&path);
        assert_eq!(back.search_engine, SearchEngine::Brave);
        assert_eq!(back.sleep_after, SleepAfter::Never);
        assert!(back.ask_where_to_save, "untouched fields are kept");
        assert_eq!(get(), back);

        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_choices_fall_back_to_defaults() {
        let s: Settings =
            serde_json::from_str(r#"{"search_engine":"altavista"}"#).unwrap_or_default();
        assert_eq!(s, Settings::default());
    }
}
