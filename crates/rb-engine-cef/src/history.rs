//! Back/forward history for tabs that were discarded. Pure: no CEF types.
//!
//! Discarding closes the browser, and a new browser starts with one history
//! entry, so back and forward would be lost. Until a Chromium patch can carry
//! the real navigation entries over (patch P1, ADR 0001), the engine keeps the
//! URLs around the page itself and moves through them on request.
//!
//! The tab's full history is `back ++ <Chromium's entries> ++ forward`.
//! Chromium handles moves within its own entries. Past either end, the engine
//! takes over:
//! - it folds Chromium's entries into the saved lists;
//! - it clears Chromium's history down to the current entry
//!   (`Page.resetNavigationHistory`);
//! - it replaces that entry with the target (`location.replace`).
//!
//! Chromium is then back to a single entry.
//!
//! The saved forward list is valid only while Chromium has a single entry. A
//! new navigation (a link, a typed address, `pushState`) adds an entry, and
//! in every browser a new navigation clears forward history. This needs no
//! transition types, which CEF passes with flags combined in a way its Rust
//! enum cannot represent.

/// Most entries kept on each side.
pub const MAX_ENTRIES: usize = 50;

/// The URLs behind and ahead of a tab's Chromium history.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SavedHistory {
    /// Oldest first.
    back: Vec<String>,
    /// Nearest first.
    forward: Vec<String>,
}

/// URLs history may return to. Others (`data:`, `blob:`, internal pages)
/// would not load again, or not the same way.
fn keep(url: &str) -> bool {
    ["http://", "https://", "file://"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

/// URLs are browsing history: never shown in logs.
impl std::fmt::Debug for SavedHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedHistory")
            .field("back", &self.back.len())
            .field("forward", &self.forward.len())
            .finish()
    }
}

/// A move the engine makes itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Where to go, by replacing the current entry.
    pub target: String,
    /// Clear Chromium's other entries first: they are now in the saved lists.
    pub reset: bool,
}

impl SavedHistory {
    /// The history to keep when a tab is discarded: `prev` (from an earlier
    /// discard) around Chromium's `entries`, where `current` is the page
    /// itself. `None` if there is nothing either side.
    pub fn capture(
        prev: Option<&SavedHistory>,
        entries: &[String],
        current: usize,
    ) -> Option<Self> {
        let mut s = prev.cloned().unwrap_or_default();
        let current = current.min(entries.len().saturating_sub(1));
        if entries.len() > 1 {
            s.forward.clear();
        }
        s.back
            .extend(entries.iter().take(current).filter(|u| keep(u)).cloned());
        let ahead = entries
            .iter()
            .skip(current + 1)
            .filter(|u| keep(u))
            .cloned();
        s.forward.splice(0..0, ahead);
        s.trim();
        (!s.is_empty()).then_some(s)
    }

    /// Saved lists from elsewhere (a restored session). Unloadable URLs are
    /// dropped and the caps apply. `None` if nothing is left.
    pub fn from_lists(back: Vec<String>, forward: Vec<String>) -> Option<Self> {
        let mut s = Self {
            back: back.into_iter().filter(|u| keep(u)).collect(),
            forward: forward.into_iter().filter(|u| keep(u)).collect(),
        };
        s.trim();
        (!s.is_empty()).then_some(s)
    }

    /// (back oldest first, forward nearest first).
    pub fn into_lists(self) -> (Vec<String>, Vec<String>) {
        (self.back, self.forward)
    }

    pub fn is_empty(&self) -> bool {
        self.back.is_empty() && self.forward.is_empty()
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// `live_entries`: how many entries Chromium has now.
    pub fn can_forward(&self, live_entries: usize) -> bool {
        live_entries <= 1 && !self.forward.is_empty()
    }

    /// Go back past Chromium's first entry. `None` unless Chromium is at its
    /// first entry and something is saved behind it.
    pub fn step_back(&mut self, entries: &[String], current: usize) -> Option<Step> {
        if current != 0 || entries.is_empty() {
            return None;
        }
        let target = self.back.pop()?;
        if entries.len() > 1 {
            self.forward.clear();
        }
        let ahead = entries.iter().filter(|u| keep(u)).cloned();
        self.forward.splice(0..0, ahead);
        self.trim();
        Some(Step {
            target,
            reset: entries.len() > 1,
        })
    }

    /// Go forward past Chromium's last entry. `None` unless Chromium has one
    /// entry and something is saved ahead of it.
    pub fn step_forward(&mut self, entries: &[String]) -> Option<Step> {
        if entries.len() != 1 || self.forward.is_empty() {
            return None;
        }
        let target = self.forward.remove(0);
        if keep(&entries[0]) {
            self.back.push(entries[0].clone());
        }
        self.trim();
        Some(Step {
            target,
            reset: false,
        })
    }

    fn trim(&mut self) {
        if self.back.len() > MAX_ENTRIES {
            self.back.drain(..self.back.len() - MAX_ENTRIES);
        }
        self.forward.truncate(MAX_ENTRIES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| format!("https://{n}.test/")).collect()
    }

    #[test]
    fn a_discard_keeps_both_sides() {
        let s = SavedHistory::capture(None, &urls(&["a", "b", "c", "d"]), 2).unwrap();
        assert_eq!(s.back, urls(&["a", "b"]));
        assert_eq!(s.forward, urls(&["d"]));
        assert!(SavedHistory::capture(None, &urls(&["a"]), 0).is_none());
    }

    #[test]
    fn walking_back_and_forward_through_saved_history() {
        // Discarded at c of a b c d; the new browser has only c.
        let mut s = SavedHistory::capture(None, &urls(&["a", "b", "c", "d"]), 2).unwrap();
        assert!(s.can_back() && s.can_forward(1));
        let step = s.step_back(&urls(&["c"]), 0).unwrap();
        assert_eq!(
            step,
            Step {
                target: urls(&["b"])[0].clone(),
                reset: false
            }
        );
        assert_eq!(s.forward, urls(&["c", "d"]));
        // Now Chromium has b.
        let step = s.step_forward(&urls(&["b"])).unwrap();
        assert_eq!(step.target, urls(&["c"])[0]);
        assert_eq!(s.back, urls(&["a", "b"]));
        assert_eq!(s.forward, urls(&["d"]));
    }

    #[test]
    fn a_new_navigation_drops_saved_forward_history() {
        let mut s = SavedHistory::capture(None, &urls(&["a", "b", "c"]), 1).unwrap();
        // The user followed a link from b: Chromium has b, x.
        assert!(!s.can_forward(2));
        // Went back to b with Chromium's own history, then past it.
        let step = s.step_back(&urls(&["b", "x"]), 0).unwrap();
        assert_eq!(
            step,
            Step {
                target: urls(&["a"])[0].clone(),
                reset: true
            }
        );
        assert_eq!(s.forward, urls(&["b", "x"]), "c is gone, as in any browser");
        // Discarding again from x folds Chromium's entries in.
        let s = SavedHistory::capture(Some(&s), &urls(&["a", "b", "x"]), 2);
        let s = s.unwrap();
        assert_eq!(s.back, urls(&["a", "b"]));
        assert!(s.forward.is_empty());
    }

    #[test]
    fn steps_only_past_chromium_ends() {
        let mut s = SavedHistory::capture(None, &urls(&["a", "b", "c"]), 1).unwrap();
        assert_eq!(s.step_back(&urls(&["b", "y"]), 1), None);
        assert_eq!(s.step_forward(&urls(&["b", "y"])), None);
        let mut empty = SavedHistory::default();
        assert_eq!(empty.step_back(&urls(&["b"]), 0), None);
    }

    #[test]
    fn only_loadable_urls_are_kept_and_lists_are_capped() {
        let entries = vec![
            "data:text/html,hi".to_owned(),
            "https://a.test/".to_owned(),
            "chrome://settings/".to_owned(),
            "https://b.test/".to_owned(),
        ];
        let s = SavedHistory::capture(None, &entries, 3).unwrap();
        assert_eq!(s.back, vec!["https://a.test/".to_owned()]);
        let many: Vec<String> = (0..120).map(|i| format!("https://{i}.test/")).collect();
        let s = SavedHistory::capture(None, &many, 60).unwrap();
        assert_eq!(s.back.len(), MAX_ENTRIES);
        assert_eq!(s.back[MAX_ENTRIES - 1], "https://59.test/", "nearest kept");
        assert_eq!(s.forward.len(), MAX_ENTRIES);
        assert_eq!(s.forward[0], "https://61.test/");
        assert!(!format!("{s:?}").contains("test"), "Debug hides URLs");
    }

    #[test]
    fn lists_from_a_session_are_cleaned() {
        let s = SavedHistory::from_lists(
            vec!["javascript:x".into(), "https://a.test/".into()],
            urls(&["c"]),
        )
        .unwrap();
        assert_eq!(s.clone().into_lists(), (urls(&["a"]), urls(&["c"])));
        assert!(SavedHistory::from_lists(vec!["data:,x".into()], vec![]).is_none());
    }
}
