//! A window's downloads as the UI shows them: the live downloads of this run
//! (from the engine) joined to the download history (ADR 0011).
//!
//! The main window's history is saved encrypted next to the session; a
//! private window keeps one in memory that goes when it closes. Live
//! downloads are known by CEF's id, history entries by their own; this maps
//! one to the other.

use crate::ui::{UiDownload, UiDownloadsButton};
use rb_engine_cef::{Download, DownloadState};
use rb_session::downloads::{self as history, DownloadHistory, Record, RecordState};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

pub struct DownloadStore {
    pub history: DownloadHistory,
    /// Where the history is saved, and the key that seals it. `None`: in
    /// memory only (a private window, no session, or no keychain).
    file: Option<(PathBuf, rb_vault::Key)>,
    /// CEF id → history id, for this run's downloads.
    live: HashMap<u32, u64>,
    /// A download finished since the page was last opened.
    pub unseen: bool,
    /// Changed since last saved.
    dirty: bool,
}

impl DownloadStore {
    /// The history from `file`, or an empty one. A file that cannot be read
    /// is left alone and nothing is saved over it this run.
    pub fn load(file: Option<(PathBuf, rb_vault::Key)>) -> Self {
        let (history, file) = match file {
            Some((path, key)) => match history::load(&path, &key) {
                Ok(h) => (h, Some((path, key))),
                Err(e) => {
                    warn!(error = %e, "download history not loaded; this run's downloads stay in memory");
                    (DownloadHistory::default(), None)
                }
            },
            None => (DownloadHistory::default(), None),
        };
        Self {
            history,
            file,
            live: HashMap::new(),
            unseen: false,
            dirty: false,
        }
    }

    pub fn saved(&self) -> bool {
        self.file.is_some()
    }

    /// Bring the history up to date with the engine's downloads. Returns
    /// whether anything changed.
    pub fn sync(&mut self, live: &[Download], page_open: bool) -> bool {
        let mut changed = false;
        for d in live {
            let state = record_state(d.state);
            let id = match self.live.get(&d.id) {
                Some(id) => *id,
                None => {
                    let id = self.history.add(Record {
                        id: 0,
                        path: d.path.clone(),
                        url: d.url.clone(),
                        started: d.started,
                        received: d.received,
                        total: d.total,
                        state,
                        paused: d.paused,
                    });
                    self.live.insert(d.id, id);
                    changed = true;
                    // Saved at once, so a crash still lists it (interrupted).
                    self.dirty = true;
                    id
                }
            };
            let was_running = self
                .history
                .get(id)
                .is_some_and(|r| r.state == RecordState::Running);
            let updated = self.history.update(id, |r| {
                r.path.clone_from(&d.path);
                r.received = d.received;
                r.total = d.total;
                r.state = state;
                r.paused = d.paused;
            });
            if updated {
                changed = true;
                if was_running && state != RecordState::Running {
                    self.dirty = true;
                    if state == RecordState::Done && !page_open {
                        self.unseen = true;
                    }
                }
            }
        }
        changed
    }

    /// Write the history if it changed (finished downloads, removals).
    pub fn save_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Some((path, key)) = &self.file {
            match history::save(path, &self.history, key) {
                Ok(()) => debug!(
                    records = self.history.records.len(),
                    "download history saved"
                ),
                Err(e) => warn!(error = %e, "could not save the download history"),
            }
        }
    }

    /// This run's CEF id for history entry `id`, if it is live.
    pub fn cef_id(&self, id: u64) -> Option<u32> {
        self.live
            .iter()
            .find_map(|(cef, rec)| (*rec == id).then_some(*cef))
    }

    /// Take entry `id` off the history. An interrupted download's partial
    /// file goes too (it can never be finished). Returns its CEF id if live.
    pub fn remove(&mut self, id: u64) -> Option<u32> {
        let record = self.history.remove(id)?;
        self.dirty = true;
        if matches!(record.state, RecordState::Interrupted) {
            remove_partial(&record.path);
        }
        let cef = self.cef_id(id);
        if let Some(cef) = cef {
            self.live.remove(&cef);
        }
        cef
    }

    /// Forget every finished download. Returns the live ones' CEF ids.
    pub fn clear(&mut self) -> Vec<u32> {
        let gone = self.history.clear_finished();
        if gone.is_empty() {
            return Vec::new();
        }
        self.dirty = true;
        let mut cef = Vec::new();
        for r in gone {
            if r.state == RecordState::Interrupted {
                remove_partial(&r.path);
            }
            if let Some(c) = self.cef_id(r.id) {
                self.live.remove(&c);
                cef.push(c);
            }
        }
        cef
    }

    /// The sidebar's list: this run's downloads still on the engine's list.
    pub fn panel(&self, live: &[Download]) -> Vec<UiDownload> {
        live.iter()
            .filter_map(|d| self.history.get(*self.live.get(&d.id)?))
            .map(|r| ui_download(r, false))
            .collect()
    }

    /// The downloads page: the whole history, newest first.
    pub fn page(&self) -> Vec<UiDownload> {
        self.history
            .records
            .iter()
            .rev()
            .map(|r| ui_download(r, true))
            .collect()
    }

    pub fn button(&self) -> UiDownloadsButton {
        let running: Vec<&Record> = self
            .history
            .records
            .iter()
            .filter(|r| r.state == RecordState::Running)
            .collect();
        let (done, total) = running.iter().fold((0i64, Some(0i64)), |(d, t), r| {
            (d + r.received, t.zip(r.total).map(|(a, b)| a + b))
        });
        UiDownloadsButton {
            any: !self.history.records.is_empty(),
            running: running.len(),
            progress: total
                .filter(|t| *t > 0 && !running.is_empty())
                .map(|t| (done as f64 / t as f64).clamp(0.0, 1.0)),
            unseen: self.unseen,
        }
    }
}

fn record_state(s: DownloadState) -> RecordState {
    match s {
        DownloadState::InProgress => RecordState::Running,
        DownloadState::Complete => RecordState::Done,
        DownloadState::Cancelled => RecordState::Cancelled,
        DownloadState::Failed => RecordState::Failed,
    }
}

/// `check_file`: report a finished download whose file is gone as
/// "deleted" (costs a file-system lookup per entry).
fn ui_download(r: &Record, check_file: bool) -> UiDownload {
    let state = match r.state {
        RecordState::Running if r.paused => "paused",
        RecordState::Running => "progress",
        RecordState::Done if check_file && !r.path.exists() => "deleted",
        RecordState::Done => "done",
        RecordState::Cancelled => "cancelled",
        RecordState::Failed => "failed",
        RecordState::Interrupted => "interrupted",
    };
    UiDownload {
        id: r.id,
        name: r.name(),
        site: site_of(&r.url),
        started: r.started,
        received: r.received,
        total: r.total,
        state,
    }
}

/// "https://files.example/a.zip" → "files.example". Only web addresses (and
/// blobs made by a web page) name a site.
pub fn site_of(url: &str) -> String {
    let rest = url.strip_prefix("blob:").unwrap_or(url);
    let Some(rest) = rest
        .strip_prefix("https://")
        .or_else(|| rest.strip_prefix("http://"))
    else {
        return String::new();
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    host.to_ascii_lowercase()
}

/// Only web addresses are downloaded again.
pub fn can_fetch_again(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Delete the partial file Ferro left for `path`, if there is one.
fn remove_partial(path: &Path) {
    let partial = rb_engine_cef::downloads::partial(path);
    if partial.is_file() {
        if let Err(e) = std::fs::remove_file(&partial) {
            warn!(error = %e, "could not delete a partial download");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(id: u32, state: DownloadState, received: i64) -> Download {
        Download {
            id,
            path: PathBuf::from(format!("/nowhere/f{id}.bin")),
            url: "https://user:pw@Files.Example/f.bin?x=1".into(),
            started: 1_800_000_000,
            received,
            total: Some(100),
            state,
            paused: false,
        }
    }

    #[test]
    fn follows_the_engine() {
        let mut s = DownloadStore::load(None);
        assert!(!s.button().any);
        assert!(s.sync(&[live(7, DownloadState::InProgress, 10)], false));
        assert!(!s.sync(&[live(7, DownloadState::InProgress, 10)], false));
        let b = s.button();
        assert_eq!((b.running, b.progress), (1, Some(0.1)));
        let id = s.page()[0].id;
        assert_eq!(s.cef_id(id), Some(7));
        assert_eq!(s.page()[0].site, "files.example");
        s.sync(&[live(7, DownloadState::Complete, 100)], false);
        assert!(s.button().unseen && s.button().running == 0);
        // The file is not there.
        assert_eq!(s.page()[0].state, "deleted");
        assert_eq!(
            s.panel(&[live(7, DownloadState::Complete, 100)])[0].state,
            "done"
        );
        // A second download, finished while the page is open.
        s.unseen = false;
        s.sync(&[live(8, DownloadState::InProgress, 1)], true);
        s.sync(&[live(8, DownloadState::Cancelled, 1)], true);
        assert!(!s.unseen);
        assert_eq!(s.page()[0].state, "cancelled");
        assert_eq!(s.clear().len(), 2);
        assert!(s.page().is_empty());
    }

    #[test]
    fn removing_an_interrupted_download_deletes_its_partial_file() {
        let dir = std::env::temp_dir().join(format!("ferro-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.iso");
        let partial = rb_engine_cef::downloads::partial(&path);
        std::fs::write(&partial, "half").unwrap();
        let mut s = DownloadStore::load(None);
        let id = s.history.add(Record {
            id: 0,
            path,
            url: "https://a.example/big.iso".into(),
            started: 1,
            received: 4,
            total: Some(8),
            state: RecordState::Interrupted,
            paused: false,
        });
        assert_eq!(s.page()[0].state, "interrupted");
        assert_eq!(s.remove(id), None);
        assert!(!partial.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sites() {
        assert_eq!(site_of("blob:https://a.example/uuid"), "a.example");
        assert_eq!(site_of("data:text/plain,hi"), "");
        assert_eq!(site_of("http://10.0.0.2:8080/x"), "10.0.0.2:8080");
        assert!(can_fetch_again("https://a.example/f"));
        assert!(!can_fetch_again("blob:https://a.example/uuid"));
        assert!(!can_fetch_again("file:///etc/passwd"));
    }
}
