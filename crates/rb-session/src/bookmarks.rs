//! Bookmarks (ADR 0012): pages the user chose to keep, newest first.
//!
//! A flat list: no folders yet. Saved encrypted like the history, since a
//! list of chosen pages is just as personal. Private windows see and add
//! bookmarks: keeping one is an explicit choice.
//!
//! Lists are hundreds of entries, so lookups scan; nothing here runs per
//! request.

use crate::sealed::{self, StoreError};
use crate::search::{Query, top_k};
use rb_vault::Key;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::path::Path;

const PURPOSE: &str = "ferro-bookmarks-v1";
pub const MAX_BOOKMARKS: usize = 10_000;
const MAX_URL_BYTES: usize = 8192;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: u64,
    pub url: String,
    #[serde(default)]
    pub title: String,
    /// Seconds since the Unix epoch.
    pub added: u64,
}

/// Addresses and titles stay out of logs.
impl fmt::Debug for Bookmark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bookmark")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmarks {
    /// Newest first.
    items: Vec<Bookmark>,
    #[serde(default)]
    next_id: u64,
}

impl Bookmarks {
    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn find(&self, url: &str) -> Option<&Bookmark> {
        self.items.iter().find(|b| b.url == url)
    }

    /// Bookmark `url`. Returns its id: the existing one if it is already
    /// bookmarked. `None` for an address that cannot be bookmarked (only
    /// web pages can) or when the list is full.
    pub fn add(&mut self, url: &str, title: &str, now: u64) -> Option<u64> {
        if let Some(b) = self.find(url) {
            return Some(b.id);
        }
        if !rb_core::url::is_web(url) || url.len() > MAX_URL_BYTES {
            return None;
        }
        if self.items.len() >= MAX_BOOKMARKS {
            return None;
        }
        self.next_id = self
            .next_id
            .max(self.items.iter().map(|b| b.id + 1).max().unwrap_or(0));
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(
            0,
            Bookmark {
                id,
                url: url.to_owned(),
                title: crate::history::clean_title(title, url),
                added: now,
            },
        );
        Some(id)
    }

    pub fn remove(&mut self, id: u64) -> Option<Bookmark> {
        let i = self.items.iter().position(|b| b.id == id)?;
        Some(self.items.remove(i))
    }

    /// Give bookmark `id` a new title. Returns whether it changed.
    pub fn rename(&mut self, id: u64, title: &str) -> bool {
        let Some(b) = self.items.iter_mut().find(|b| b.id == id) else {
            return false;
        };
        let title = crate::history::clean_title(title, &b.url);
        if b.title == title {
            return false;
        }
        b.title = title;
        true
    }

    /// Bookmarks matching `query`: best match first, then newest. With an
    /// empty query, all of them (up to `limit`) in list order.
    pub fn search(&self, query: &Query, limit: usize) -> Vec<&Bookmark> {
        let hits = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, b)| Some((query.score(&b.title, &b.url)?, i, b)))
            .collect();
        top_k(hits, limit, |a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)))
            .into_iter()
            .map(|(_, _, b)| b)
            .collect()
    }
}

/// Encrypt and write the bookmarks.
pub fn save(path: &Path, bookmarks: &Bookmarks, key: &Key) -> io::Result<()> {
    sealed::save(path, key, PURPOSE, bookmarks)
}

/// Read the bookmarks; none when there is no file.
pub fn load(path: &Path, key: &Key) -> Result<Bookmarks, StoreError> {
    sealed::load(path, key, PURPOSE, MAX_FILE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_find_rename_remove() {
        let mut b = Bookmarks::default();
        let a = b.add("https://a.example/", "A", 1).unwrap();
        let c = b.add("https://c.example/docs", "Docs", 2).unwrap();
        assert_eq!(b.add("https://a.example/", "again", 3), Some(a));
        assert_eq!(b.add("file:///etc/passwd", "x", 3), None);
        assert_eq!(b.items()[0].id, c, "newest first");
        assert!(b.rename(a, "Alpha"));
        assert!(!b.rename(a, " Alpha "));
        assert_eq!(b.find("https://a.example/").unwrap().title, "Alpha");
        assert_eq!(b.search(&Query::new("docs"), 10).len(), 1);
        assert_eq!(b.search(&Query::new(""), 10).len(), 2);
        assert_eq!(b.remove(a).unwrap().id, a);
        assert!(b.remove(a).is_none());
        // Ids are not reused.
        assert!(b.add("https://d.example/", "", 4).unwrap() > c);
        assert!(!format!("{b:?}").contains("example"));
    }

    #[test]
    fn saved_encrypted() {
        let dir = std::env::temp_dir().join(format!("rb-bm-{}", std::process::id()));
        let path = dir.join("bookmarks.bin");
        let key = Key::generate();
        let mut b = Bookmarks::default();
        b.add("https://clinic.example/appointments", "My appointments", 1);
        save(&path, &b, &key).unwrap();
        let raw = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        assert!(!raw.contains("clinic") && !raw.contains("appointments"));
        assert_eq!(load(&path, &key).unwrap(), b);
        assert!(matches!(
            load(&path, &Key::generate()),
            Err(StoreError::Sealed(_))
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
