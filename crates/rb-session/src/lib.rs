//! Session save and restore: which tabs are open, in which workspace and
//! group, which are pinned, and which one was showing.
//!
//! Design: `docs/adr/0006-session-file.md`. The whole session is one small
//! JSON file, replaced atomically (write a temporary file, flush it to disk,
//! rename it over the old one). The previous version is kept as a backup, so
//! a crash at any point leaves a complete session to restore.
//!
//! Restored tabs come back **unloaded**: only the tab that was showing is
//! loaded at startup, so restoring a hundred tabs costs nothing up front.
//!
//! Page state (what was typed into tabs, and their back/forward history) is
//! saved only encrypted, inside the same file (see `page_state` and ADR 0009).
//!
//! Not saved: lifecycle states and page signals (they describe a running
//! page).

pub mod bookmarks;
pub mod downloads;
pub mod history;
pub mod icons;
pub mod page_state;
pub mod sealed;
pub mod search;

use rb_core::{Millis, TabId, WorkspaceId};
use rb_tabs::TabStore;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tracing::warn;

/// Bumped only for changes older versions cannot read. Adding a field with
/// a default is not one of them.
pub const FORMAT_VERSION: u32 = 1;

/// Larger session files are refused rather than read into memory.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    /// Index of the workspace that was showing.
    #[serde(default)]
    pub current: usize,
    pub workspaces: Vec<SavedWorkspace>,
    /// The tabs' page state, encrypted (`page_state::seal`), as base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub name: String,
    /// Index into `tabs` of the tab that was showing.
    #[serde(default)]
    pub active: Option<usize>,
    #[serde(default)]
    pub groups: Vec<SavedGroup>,
    /// In display order (pinned tabs first).
    pub tabs: Vec<SavedTab>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedGroup {
    pub name: String,
    #[serde(default)]
    pub color: u8,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    /// The user's "never sleep" choice.
    #[serde(default)]
    pub keep_awake: bool,
    /// Index into the workspace's `groups`.
    #[serde(default)]
    pub group: Option<usize>,
}

impl Session {
    pub fn tab_count(&self) -> usize {
        self.workspaces.iter().map(|w| w.tabs.len()).sum()
    }
}

/// The session as it stands, with `current` as the showing workspace.
pub fn capture(store: &TabStore, current: WorkspaceId) -> Session {
    let mut current_index = 0;
    let workspaces = store
        .workspaces()
        .enumerate()
        .map(|(i, ws)| {
            if ws.id == current {
                current_index = i;
            }
            let group_ids: Vec<_> = store.groups_in(ws.id).map(|g| g.id).collect();
            let groups = store
                .groups_in(ws.id)
                .map(|g| SavedGroup {
                    name: g.name.clone(),
                    color: g.color,
                    collapsed: g.collapsed,
                })
                .collect();
            let tabs: Vec<_> = store
                .tabs_in(ws.id)
                .map(|it| it.collect::<Vec<_>>())
                .unwrap_or_default();
            SavedWorkspace {
                color: ws.color,
                icon: ws.icon.clone(),
                name: ws.name.clone(),
                active: ws.active.and_then(|a| tabs.iter().position(|t| t.id == a)),
                groups,
                tabs: tabs
                    .iter()
                    .map(|t| SavedTab {
                        url: t.url.clone(),
                        title: if t.title == t.url {
                            String::new()
                        } else {
                            t.title.clone()
                        },
                        pinned: t.pinned,
                        keep_awake: t.signals.keep_awake,
                        group: t
                            .group
                            .and_then(|g| group_ids.iter().position(|id| *id == g)),
                    })
                    .collect(),
            }
        })
        .collect();
    Session {
        version: FORMAT_VERSION,
        current: current_index,
        workspaces,
        page_state: None,
    }
}

/// A tab model rebuilt from a session.
#[derive(Debug)]
pub struct Restored {
    pub store: TabStore,
    /// The workspace to show.
    pub current: WorkspaceId,
    /// The tab to load and show in it, if any.
    pub active: Option<TabId>,
    /// Back/forward history to hand to the engine, from the page state.
    pub histories: Vec<(TabId, page_state::History)>,
}

/// Rebuild the tab model. Every tab starts unloaded. Tolerant of hand-edited
/// files: bad indexes are ignored and `javascript:` URLs are dropped. An
/// empty session gives one empty workspace called "Main".
///
/// `page` is the session's decrypted page state, if any: snapshots go back
/// onto their tabs, and histories are returned for the engine.
pub fn restore(session: &Session, page: Option<&page_state::PageState>, now: Millis) -> Restored {
    let mut store = TabStore::new();
    let mut current = None;
    let mut active = None;
    let mut all_ids = Vec::with_capacity(session.workspaces.len());
    for (wi, saved) in session.workspaces.iter().enumerate() {
        let ws = store.add_workspace(saved.name.clone());
        let _ = store.set_workspace_style(ws, saved.color, saved.icon.clone());
        let groups: Vec<_> = saved
            .groups
            .iter()
            .filter_map(|g| {
                let id = store.add_group(ws, g.name.clone(), g.color).ok()?;
                store.group_mut(id).ok()?.collapsed = g.collapsed;
                Some(id)
            })
            .collect();
        let mut ids = Vec::with_capacity(saved.tabs.len());
        for t in &saved.tabs {
            if t.url
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("javascript:")
            {
                warn!("session: dropped a javascript: URL");
                ids.push(None);
                continue;
            }
            let Ok(id) = store.open(ws, t.url.clone(), None, now) else {
                ids.push(None);
                continue;
            };
            if let Ok(tab) = store.tab_mut(id) {
                if !t.title.is_empty() {
                    tab.title = t.title.clone();
                }
                tab.signals.keep_awake = t.keep_awake;
            }
            if t.pinned {
                let _ = store.set_pinned(id, true);
            }
            if let Some(&g) = t.group.and_then(|g| groups.get(g)) {
                let _ = store.set_group(id, Some(g));
            }
            ids.push(Some(id));
        }
        let ws_active = saved.active.and_then(|i| ids.get(i).copied().flatten());
        if let Some(tab) = ws_active {
            let _ = store.remember_active(ws, tab);
        }
        if wi == session.current {
            current = Some(ws);
            active = ws_active;
        }
        all_ids.push(ids);
    }
    let histories = page
        .map(|p| page_state::apply(session, p, &all_ids, &mut store))
        .unwrap_or_default();
    let current = match current.or_else(|| store.workspaces().next().map(|w| w.id)) {
        Some(ws) => ws,
        None => store.add_workspace("Main"),
    };
    Restored {
        store,
        current,
        active,
        histories,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session I/O: {0}")]
    Io(#[from] io::Error),
    #[error("session file is damaged: {0}")]
    Damaged(String),
    #[error("session was saved by a newer Ferro (format {0})")]
    TooNew(u32),
}

/// Where the previous session is kept.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".bak");
    PathBuf::from(p)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".tmp");
    PathBuf::from(p)
}

/// Read the session. `Ok(None)` when there is none. A damaged file falls
/// back to the backup; if both are damaged, the error says so and the caller
/// should move the files aside rather than overwrite them.
pub fn load(path: &Path) -> Result<Option<Session>, SessionError> {
    match read(path) {
        Ok(found) => {
            if found.is_some() {
                return Ok(found);
            }
            // No main file: a crash between the two renames in `save`
            // leaves only the backup.
            read(&backup_path(path))
        }
        Err(SessionError::Damaged(e)) => {
            warn!(error = %e, "session file damaged; trying the backup");
            match read(&backup_path(path)) {
                Ok(Some(s)) => Ok(Some(s)),
                Ok(None) => Err(SessionError::Damaged(e)),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn read(path: &Path) -> Result<Option<Session>, SessionError> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let len = file.metadata()?.len();
    if len > MAX_FILE_BYTES {
        return Err(SessionError::Damaged(format!("{len} bytes")));
    }
    let value: serde_json::Value = serde_json::from_reader(io::BufReader::new(file))
        .map_err(|e| SessionError::Damaged(e.to_string()))?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| SessionError::Damaged("no version".into()))?;
    let version = u32::try_from(version).unwrap_or(u32::MAX);
    if version > FORMAT_VERSION {
        return Err(SessionError::TooNew(version));
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| SessionError::Damaged(e.to_string()))
}

/// Write the session atomically and keep the previous one as a backup.
/// The file is readable by the user only: it lists the sites they have open.
pub fn save(path: &Path, session: &Session) -> io::Result<()> {
    let json = serde_json::to_vec(session).map_err(io::Error::other)?;
    write_atomic(path, &json, true)
}

/// Replace `path` with `bytes` so that a crash leaves either the old or the
/// new file, never a mix. With `backup`, the old file is kept beside it.
/// The file is readable by the user only.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], backup: bool) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = temp_path(path);
    {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if backup && path.exists() {
        fs::rename(path, backup_path(path))?;
    }
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        // Make the renames themselves durable.
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Move a damaged session (and its backup) aside so a new one can be saved
/// without destroying it. Returns where the main file went.
pub fn quarantine(path: &Path, stamp: u64) -> io::Result<PathBuf> {
    let mut dest = path.as_os_str().to_owned();
    dest.push(format!(".damaged-{stamp}"));
    let dest = PathBuf::from(dest);
    if path.exists() {
        fs::rename(path, &dest)?;
    }
    let bak = backup_path(path);
    if bak.exists() {
        let mut bak_dest = dest.as_os_str().to_owned();
        bak_dest.push(".bak");
        fs::rename(&bak, PathBuf::from(bak_dest))?;
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rb_core::TabState;

    fn sample() -> (TabStore, WorkspaceId) {
        let mut s = TabStore::new();
        let main = s.add_workspace("Main");
        let work = s.add_workspace("Work");
        let g = s.add_group(main, "Trip", 2).unwrap();
        let a = s
            .open(main, "https://a.example/", None, Millis::ZERO)
            .unwrap();
        let b = s
            .open(main, "https://b.example/", None, Millis::ZERO)
            .unwrap();
        let c = s
            .open(main, "https://c.example/", None, Millis::ZERO)
            .unwrap();
        s.tab_mut(b).unwrap().title = "B site".into();
        s.tab_mut(c).unwrap().signals.keep_awake = true;
        s.set_pinned(c, true).unwrap();
        s.set_group(a, Some(g)).unwrap();
        s.activate(b, Millis(5)).unwrap();
        let w = s
            .open(work, "https://w.example/", None, Millis::ZERO)
            .unwrap();
        s.remember_active(work, w).unwrap();
        (s, main)
    }

    #[test]
    fn capture_then_restore_round_trips() {
        let (store, main) = sample();
        let session = capture(&store, main);
        assert_eq!(session.tab_count(), 4);
        let r = restore(&session, None, Millis(100));
        // Same session again, ids aside.
        assert_eq!(capture(&r.store, r.current), session);

        let tabs: Vec<_> = r.store.tabs_in(r.current).unwrap().collect();
        assert_eq!(tabs[0].url, "https://c.example/");
        assert!(tabs[0].pinned && tabs[0].signals.keep_awake);
        assert!(tabs.iter().all(|t| t.state == TabState::Unloaded));
        assert_eq!(r.store.tab(r.active.unwrap()).unwrap().title, "B site");
        assert!(tabs.iter().any(|t| t.group.is_some()));
        let work = r.store.workspaces().find(|w| w.name == "Work").unwrap();
        assert!(work.active.is_some(), "other workspaces remember their tab");
    }

    #[test]
    fn restore_tolerates_bad_data() {
        let session: Session = serde_json::from_str(
            r#"{"version":1,"current":7,"workspaces":[{"name":"Main","active":9,
                "tabs":[{"url":"JavaScript:alert(1)"},{"url":"https://ok.example/","group":4}]}]}"#,
        )
        .unwrap();
        let r = restore(&session, None, Millis::ZERO);
        let urls: Vec<_> = r
            .store
            .tabs_in(r.current)
            .unwrap()
            .map(|t| t.url.clone())
            .collect();
        assert_eq!(urls, vec!["https://ok.example/"]);
        assert_eq!(r.active, None);

        let empty = restore(
            &Session {
                version: 1,
                current: 0,
                workspaces: vec![],
                page_state: None,
            },
            None,
            Millis::ZERO,
        );
        assert_eq!(empty.store.workspace(empty.current).unwrap().name, "Main");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rb-session-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn save_and_load_with_backup() {
        let dir = temp_dir("save");
        let path = dir.join("session.json");
        assert!(load(&path).unwrap().is_none());

        let (store, main) = sample();
        let first = capture(&store, main);
        save(&path, &first).unwrap();
        let mut second = first.clone();
        second.workspaces[0].tabs.pop();
        save(&path, &second).unwrap();
        assert_eq!(load(&path).unwrap(), Some(second));

        // Damaged main file: the backup (the previous save) is used.
        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load(&path).unwrap(), Some(first.clone()));

        // Crash between the renames: only the backup exists.
        fs::remove_file(&path).unwrap();
        assert_eq!(load(&path).unwrap(), Some(first));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            save(&path, &capture(&store, main)).unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_newer_formats_and_quarantines_damage() {
        let dir = temp_dir("bad");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");
        fs::write(&path, br#"{"version":99,"workspaces":[]}"#).unwrap();
        assert!(matches!(load(&path), Err(SessionError::TooNew(99))));

        fs::write(&path, b"garbage").unwrap();
        assert!(matches!(load(&path), Err(SessionError::Damaged(_))));
        let moved = quarantine(&path, 42).unwrap();
        assert!(moved.exists() && !path.exists());
        assert!(load(&path).unwrap().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
