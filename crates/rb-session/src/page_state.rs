//! Page state: what the user typed into tabs (snapshots, ADR 0005) and their
//! back/forward history (ADR 0008). It is saved inside the session file, but
//! only encrypted (ADR 0009): the session stores the sealed blob as base64,
//! so the tab list and its page state are always replaced together.
//!
//! Entries point at tabs by position (workspace, tab) as `capture` writes
//! them, and carry the tab's URL: an entry whose tab is gone or shows
//! another page is dropped, never applied elsewhere.

use crate::Session;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rb_core::{PageSnapshot, TabId};
use rb_tabs::TabStore;
use rb_vault::{Key, VaultError};
use serde::{Deserialize, Serialize};
use std::fmt;
use tracing::warn;

/// The vault purpose: a blob sealed for anything else does not open here.
pub const PURPOSE: &str = "ferro.session.page-state.v1";

/// Most page state kept, before encryption. Past it, the largest snapshots
/// are left out (the tabs and their history are still saved).
pub const MAX_BYTES: usize = 24 * 1024 * 1024;

/// One snapshot larger than this is dropped on load: the engine never makes
/// one (its own limit is 8 MiB).
const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

/// Most history entries kept on each side, as in the engine.
const MAX_HISTORY: usize = 50;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageState {
    pub pages: Vec<SavedPage>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPage {
    /// Index into `Session::workspaces`.
    pub workspace: usize,
    /// Index into that workspace's `tabs`.
    pub tab: usize,
    /// The tab's URL when saved; nothing is applied to a tab at another URL.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SavedSnapshot>,
    /// Oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub back: Vec<String>,
    /// Nearest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forward: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSnapshot {
    pub url: String,
    pub fields: usize,
    pub data: String,
}

// Typed text and browsing history: logs show only sizes.
impl fmt::Debug for PageState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageState")
            .field("pages", &self.pages.len())
            .finish()
    }
}

impl fmt::Debug for SavedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedPage")
            .field("workspace", &self.workspace)
            .field("tab", &self.tab)
            .field("snapshot", &self.snapshot)
            .field("back", &self.back.len())
            .field("forward", &self.forward.len())
            .finish()
    }
}

impl fmt::Debug for SavedSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedSnapshot")
            .field("fields", &self.fields)
            .field("data", &format_args!("<{} bytes>", self.data.len()))
            .finish()
    }
}

impl From<&PageSnapshot> for SavedSnapshot {
    fn from(s: &PageSnapshot) -> Self {
        Self {
            url: s.url.clone(),
            fields: s.fields,
            data: s.data.clone(),
        }
    }
}

impl From<SavedSnapshot> for PageSnapshot {
    fn from(s: SavedSnapshot) -> Self {
        Self {
            url: s.url,
            fields: s.fields,
            data: s.data,
        }
    }
}

/// A tab's back and forward lists, as the engine reports them.
pub type History = (Vec<String>, Vec<String>);

/// The page state of every tab, in the order `crate::capture` lists them.
/// `history` gives a tab's back/forward lists (the engine holds them).
pub fn capture(store: &TabStore, history: impl Fn(TabId) -> Option<History>) -> PageState {
    let mut pages = Vec::new();
    for (wi, ws) in store.workspaces().enumerate() {
        let Ok(tabs) = store.tabs_in(ws.id) else {
            continue;
        };
        for (ti, t) in tabs.enumerate() {
            let snapshot = t.snapshot.as_ref().map(SavedSnapshot::from);
            let (back, forward) = history(t.id).unwrap_or_default();
            if snapshot.is_none() && back.is_empty() && forward.is_empty() {
                continue;
            }
            pages.push(SavedPage {
                workspace: wi,
                tab: ti,
                url: t.url.clone(),
                snapshot,
                back,
                forward,
            });
        }
    }
    PageState { pages }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PageStateError {
    #[error("page state is not valid base64")]
    Encoding,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("page state is damaged: {0}")]
    Damaged(String),
}

/// Encrypt for the session file. Leaves out the largest snapshots if the
/// whole would exceed `MAX_BYTES`.
pub fn seal(state: &PageState, key: &Key) -> String {
    let mut state = std::borrow::Cow::Borrowed(state);
    loop {
        let json = zeroize::Zeroizing::new(serde_json::to_vec(&*state).unwrap_or_default());
        if json.len() <= MAX_BYTES {
            return BASE64.encode(rb_vault::seal(key, PURPOSE, &json));
        }
        let largest = state
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| Some((i, p.snapshot.as_ref()?.data.len())))
            .max_by_key(|(_, len)| *len);
        let Some((i, len)) = largest else {
            // Only history left over the limit: save none rather than fail.
            return BASE64.encode(rb_vault::seal(key, PURPOSE, b"{\"pages\":[]}"));
        };
        warn!(bytes = len, "page state too large; leaving a snapshot out");
        state.to_mut().pages[i].snapshot = None;
    }
}

/// Decrypt what `seal` made.
pub fn open(blob: &str, key: &Key) -> Result<PageState, PageStateError> {
    let sealed = BASE64
        .decode(blob.trim())
        .map_err(|_| PageStateError::Encoding)?;
    let json = rb_vault::open(key, PURPOSE, &sealed)?;
    serde_json::from_slice(&json).map_err(|e| PageStateError::Damaged(e.to_string()))
}

/// URLs history may return to, as in the engine.
fn keep_url(url: &str) -> bool {
    ["http://", "https://", "file://"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

/// Restore page state onto tabs rebuilt from `session`. `ids[w][t]` is the
/// tab made from `session.workspaces[w].tabs[t]`, if any. Snapshots go onto
/// the tabs; histories are returned for the engine.
pub(crate) fn apply(
    session: &Session,
    state: &PageState,
    ids: &[Vec<Option<TabId>>],
    store: &mut TabStore,
) -> Vec<(TabId, History)> {
    let mut histories = Vec::new();
    for page in &state.pages {
        let Some(id) = ids
            .get(page.workspace)
            .and_then(|w| w.get(page.tab))
            .copied()
            .flatten()
        else {
            continue;
        };
        let saved_url = session
            .workspaces
            .get(page.workspace)
            .and_then(|w| w.tabs.get(page.tab))
            .map(|t| t.url.as_str());
        let Ok(tab) = store.tab_mut(id) else { continue };
        if saved_url != Some(page.url.as_str()) || tab.url != page.url {
            continue;
        }
        if let Some(s) = &page.snapshot {
            if s.url == page.url && s.data.len() <= MAX_SNAPSHOT_BYTES {
                tab.snapshot = Some(s.clone().into());
            }
        }
        let clean = |list: &[String], newest_last: bool| -> Vec<String> {
            let kept: Vec<String> = list.iter().filter(|u| keep_url(u)).cloned().collect();
            if kept.len() <= MAX_HISTORY {
                kept
            } else if newest_last {
                kept[kept.len() - MAX_HISTORY..].to_vec()
            } else {
                kept[..MAX_HISTORY].to_vec()
            }
        };
        let back = clean(&page.back, true);
        let forward = clean(&page.forward, false);
        if !back.is_empty() || !forward.is_empty() {
            histories.push((id, (back, forward)));
        }
    }
    histories
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capture as capture_session, restore};
    use rb_core::Millis;

    fn snap(url: &str, text: &str) -> PageSnapshot {
        PageSnapshot {
            url: url.into(),
            fields: 1,
            data: format!("{{\"t\":\"{text}\"}}"),
        }
    }

    /// Two workspaces; tab b has typed text, tab w has history.
    fn sample() -> (TabStore, rb_core::WorkspaceId, TabId, TabId) {
        let mut s = TabStore::new();
        let main = s.add_workspace("Main");
        let work = s.add_workspace("Work");
        s.open(main, "https://a.example/", None, Millis::ZERO)
            .unwrap();
        let b = s
            .open(main, "https://b.example/", None, Millis::ZERO)
            .unwrap();
        s.tab_mut(b).unwrap().snapshot = Some(snap("https://b.example/", "draft"));
        let w = s
            .open(work, "https://w.example/2", None, Millis::ZERO)
            .unwrap();
        (s, main, b, w)
    }

    fn history_of(w: TabId) -> impl Fn(TabId) -> Option<History> {
        move |id| {
            (id == w).then(|| {
                (
                    vec!["https://w.example/1".into(), "javascript:alert(1)".into()],
                    vec!["https://w.example/3".into()],
                )
            })
        }
    }

    #[test]
    fn encrypted_round_trip_restores_snapshots_and_history() {
        let (store, main, b, w) = sample();
        let key = Key::generate();
        let mut session = capture_session(&store, main);
        let state = capture(&store, history_of(w));
        assert_eq!(state.pages.len(), 2);
        session.page_state = Some(seal(&state, &key));

        // What reaches the disk holds neither the text nor the history.
        let json = serde_json::to_string(&session).unwrap();
        assert!(!json.contains("draft") && !json.contains("w.example/1"));

        let back: Session = serde_json::from_str(&json).unwrap();
        let opened = open(back.page_state.as_deref().unwrap(), &key).unwrap();
        assert_eq!(opened, state);
        let r = restore(&back, Some(&opened), Millis::ZERO);
        let tabs: Vec<_> = r.store.tabs_in(r.current).unwrap().collect();
        assert_eq!(tabs[1].snapshot, store.tab(b).unwrap().snapshot);
        assert!(tabs[0].snapshot.is_none());
        let (id, (back_list, forward)) = &r.histories[0];
        assert_eq!(r.store.tab(*id).unwrap().url, "https://w.example/2");
        assert_eq!(back_list, &vec!["https://w.example/1".to_string()]);
        assert_eq!(forward, &vec!["https://w.example/3".to_string()]);
    }

    #[test]
    fn entries_for_other_pages_are_dropped() {
        let (store, main, _, w) = sample();
        let mut session = capture_session(&store, main);
        let mut state = capture(&store, history_of(w));
        // The tab at that position now shows another page.
        session.workspaces[0].tabs[1].url = "https://other.example/".into();
        // An entry pointing nowhere.
        state.pages.push(SavedPage {
            workspace: 9,
            tab: 0,
            url: "https://a.example/".into(),
            snapshot: Some((&snap("https://a.example/", "x")).into()),
            back: vec![],
            forward: vec![],
        });
        let r = restore(&session, Some(&state), Millis::ZERO);
        assert!(
            r.store
                .tabs_in(r.current)
                .unwrap()
                .all(|t| t.snapshot.is_none())
        );
        assert_eq!(r.histories.len(), 1, "the history tab still matches");
    }

    #[test]
    fn wrong_key_or_damage_is_an_error() {
        let (store, _, _, w) = sample();
        let sealed = seal(&capture(&store, history_of(w)), &Key::generate());
        assert_eq!(
            open(&sealed, &Key::generate()),
            Err(PageStateError::Vault(VaultError::Decrypt))
        );
        assert_eq!(
            open("%%not base64%%", &Key::generate()),
            Err(PageStateError::Encoding)
        );
    }

    #[test]
    fn oversized_state_leaves_out_the_largest_snapshot() {
        let (mut store, _, b, w) = sample();
        let big = "x".repeat(MAX_BYTES);
        store.tab_mut(b).unwrap().snapshot = Some(PageSnapshot {
            url: "https://b.example/".into(),
            fields: 1,
            data: big,
        });
        let key = Key::generate();
        let state = open(&seal(&capture(&store, history_of(w)), &key), &key).unwrap();
        assert!(state.pages.iter().all(|p| p.snapshot.is_none()));
        assert!(state.pages.iter().any(|p| !p.back.is_empty()));
    }

    #[test]
    fn debug_hides_content() {
        let (store, _, _, w) = sample();
        let text = format!("{:?}", capture(&store, history_of(w)).pages);
        assert!(!text.contains("draft") && !text.contains("w.example"));
    }
}
