//! Download history: what was downloaded, from where, and where it was
//! saved (ADR 0011).
//!
//! File names and addresses say a lot about someone, so the history is
//! saved only encrypted (ADR 0009's key and cipher), in its own file next to
//! the session. Without a key it stays in memory for the run. Private
//! windows keep none.
//!
//! A download still running when the history is saved is stored as
//! `Interrupted`: if Ferro stops before it finishes, that is what it was.

use crate::write_atomic;
use rb_vault::Key;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// The vault purpose: a blob sealed for anything else does not open here.
const PURPOSE: &str = "ferro-downloads-v1";
/// The oldest entries go beyond this many.
pub const MAX_RECORDS: usize = 2000;
/// Larger files are refused rather than read into memory.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordState {
    Running,
    Done,
    Cancelled,
    Failed,
    /// Ferro stopped (quit or crashed) before it finished.
    Interrupted,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    /// Where it is saved.
    pub path: PathBuf,
    pub url: String,
    /// Seconds since the Unix epoch.
    pub started: u64,
    pub received: i64,
    #[serde(default)]
    pub total: Option<i64>,
    pub state: RecordState,
    #[serde(default)]
    pub paused: bool,
}

impl Record {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn finished(&self) -> bool {
        !matches!(self.state, RecordState::Running)
    }
}

/// Names and addresses stay out of logs.
impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("id", &self.id)
            .field("received", &self.received)
            .field("total", &self.total)
            .field("state", &self.state)
            .finish()
    }
}

/// The history, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadHistory {
    pub records: Vec<Record>,
    #[serde(default)]
    next_id: u64,
}

impl DownloadHistory {
    /// A new entry; returns its id.
    pub fn add(&mut self, mut record: Record) -> u64 {
        self.next_id = self
            .next_id
            .max(self.records.iter().map(|r| r.id + 1).max().unwrap_or(0));
        let id = self.next_id;
        record.id = id;
        self.next_id += 1;
        self.records.push(record);
        if self.records.len() > MAX_RECORDS {
            let extra = self.records.len() - MAX_RECORDS;
            self.records.drain(..extra);
        }
        id
    }

    pub fn get(&self, id: u64) -> Option<&Record> {
        self.records.iter().find(|r| r.id == id)
    }

    /// Apply `f` to entry `id`. Returns whether it changed.
    pub fn update(&mut self, id: u64, f: impl FnOnce(&mut Record)) -> bool {
        let Some(r) = self.records.iter_mut().find(|r| r.id == id) else {
            return false;
        };
        let before = r.clone();
        f(r);
        *r != before
    }

    pub fn remove(&mut self, id: u64) -> Option<Record> {
        let i = self.records.iter().position(|r| r.id == id)?;
        Some(self.records.remove(i))
    }

    /// Forget every finished entry (the files stay). Returns them.
    pub fn clear_finished(&mut self) -> Vec<Record> {
        let (gone, keep) = std::mem::take(&mut self.records)
            .into_iter()
            .partition(Record::finished);
        self.records = keep;
        gone
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("could not read the download history: {0}")]
    Io(#[from] io::Error),
    #[error("the download history file is too large")]
    TooLarge,
    #[error("could not decrypt the download history (another key, or damaged)")]
    Sealed(#[from] rb_vault::VaultError),
    #[error("the download history is damaged: {0}")]
    Damaged(String),
}

/// Encrypt and write the history, replacing the file atomically.
pub fn save(path: &Path, history: &DownloadHistory, key: &Key) -> io::Result<()> {
    let mut saved = history.clone();
    for r in &mut saved.records {
        if r.state == RecordState::Running {
            r.state = RecordState::Interrupted;
            r.paused = false;
        }
    }
    let json = zeroize::Zeroizing::new(serde_json::to_vec(&saved).map_err(io::Error::other)?);
    write_atomic(path, &rb_vault::seal(key, PURPOSE, &json), false)
}

/// Read the history; an empty one when there is no file.
pub fn load(path: &Path, key: &Key) -> Result<DownloadHistory, HistoryError> {
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DownloadHistory::default()),
        Err(e) => return Err(e.into()),
    };
    if size > MAX_FILE_BYTES {
        return Err(HistoryError::TooLarge);
    }
    let sealed = std::fs::read(path)?;
    let json = rb_vault::open(key, PURPOSE, &sealed)?;
    let mut history: DownloadHistory =
        serde_json::from_slice(&json).map_err(|e| HistoryError::Damaged(e.to_string()))?;
    // Nothing is running at startup.
    for r in &mut history.records {
        if r.state == RecordState::Running {
            r.state = RecordState::Interrupted;
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(state: RecordState) -> Record {
        Record {
            id: 0,
            path: PathBuf::from("/home/me/Downloads/tax-return-2026.pdf"),
            url: "https://bank.example/statement?id=42".into(),
            started: 1_800_000_000,
            received: 10,
            total: Some(20),
            state,
            paused: false,
        }
    }

    #[test]
    fn ids_and_limits() {
        let mut h = DownloadHistory::default();
        let a = h.add(rec(RecordState::Done));
        let b = h.add(rec(RecordState::Running));
        assert_ne!(a, b);
        assert!(h.update(b, |r| r.received = 20));
        assert!(!h.update(b, |r| r.received = 20));
        assert_eq!(h.clear_finished().len(), 1);
        assert_eq!(h.records.len(), 1);
        // Ids are never reused, even after removal.
        h.remove(b);
        assert!(h.add(rec(RecordState::Done)) > b);
        for _ in 0..MAX_RECORDS + 5 {
            h.add(rec(RecordState::Done));
        }
        assert_eq!(h.records.len(), MAX_RECORDS);
        assert!(!format!("{h:?}").contains("bank") && !format!("{h:?}").contains("tax"));
    }

    #[test]
    fn saved_encrypted_and_running_becomes_interrupted() {
        let dir = std::env::temp_dir().join(format!("rb-dlh-{}", std::process::id()));
        let path = dir.join("downloads.bin");
        let key = Key::generate();
        let mut h = DownloadHistory::default();
        h.add(rec(RecordState::Done));
        let running = h.add(rec(RecordState::Running));
        save(&path, &h, &key).unwrap();
        let raw = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("bank.example") && !text.contains("tax-return"));
        let back = load(&path, &key).unwrap();
        assert_eq!(back.records.len(), 2);
        assert_eq!(back.get(running).unwrap().state, RecordState::Interrupted);
        assert!(matches!(
            load(&path, &Key::generate()),
            Err(HistoryError::Sealed(_))
        ));
        assert_eq!(
            load(&dir.join("none.bin"), &key).unwrap(),
            DownloadHistory::default()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
