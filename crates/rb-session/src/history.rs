//! Browsing history (ADR 0012): the pages visited, one entry per address,
//! with its title, when it was last visited and how often.
//!
//! Addresses say a lot about someone, so the history is saved only
//! encrypted, in its own file next to the session. Private windows record
//! nothing. Entries older than [`MAX_AGE_SECS`] go, and beyond
//! [`MAX_ENTRIES`] the least recently visited go first.
//!
//! In memory: a `Vec` of entries and a `HashMap` from address to index, so
//! a visit, a title change and a removal cost O(1). Listing and searching
//! scan every entry once and sort only what they return.

use crate::sealed::{self, StoreError};
use crate::search::{Query, top_k};
use rb_vault::Key;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::Path;

const PURPOSE: &str = "ferro-history-v1";
pub const MAX_ENTRIES: usize = 20_000;
pub const MAX_AGE_SECS: u64 = 90 * 24 * 60 * 60;
/// Longer addresses (usually data packed into a query) are not recorded.
const MAX_URL_BYTES: usize = 2048;
const MAX_TITLE_CHARS: usize = 300;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    /// Empty until the page reports one.
    #[serde(default)]
    pub title: String,
    /// Seconds since the Unix epoch.
    pub last_visit: u64,
    pub visits: u32,
}

/// Addresses and titles stay out of logs.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("last_visit", &self.last_visit)
            .field("visits", &self.visits)
            .finish_non_exhaustive()
    }
}

#[derive(Default, Clone)]
pub struct History {
    entries: Vec<Entry>,
    /// Address → index in `entries`.
    index: HashMap<String, usize>,
}

/// Addresses stay out of logs.
impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("History")
            .field("entries", &self.entries.len())
            .finish()
    }
}

impl History {
    /// Rebuilt from saved entries: duplicates merged, old ones dropped.
    fn from_entries(entries: Vec<Entry>, now: u64) -> Self {
        let mut h = Self::default();
        for e in entries {
            if !recordable(&e.url) {
                continue;
            }
            match h.index.get(&e.url) {
                Some(&i) => {
                    let kept = &mut h.entries[i];
                    kept.visits = kept.visits.saturating_add(e.visits);
                    if e.last_visit > kept.last_visit {
                        kept.last_visit = e.last_visit;
                        kept.title = e.title;
                    }
                }
                None => {
                    h.index.insert(e.url.clone(), h.entries.len());
                    h.entries.push(e);
                }
            }
        }
        h.prune(now);
        h
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, url: &str) -> Option<&Entry> {
        self.index.get(url).map(|&i| &self.entries[i])
    }

    /// Record a visit to `url` at `now`. False if it is not an address
    /// history keeps (only web pages are).
    pub fn visit(&mut self, url: &str, now: u64) -> bool {
        if !recordable(url) {
            return false;
        }
        match self.index.get(url) {
            Some(&i) => {
                let e = &mut self.entries[i];
                e.visits = e.visits.saturating_add(1);
                e.last_visit = e.last_visit.max(now);
            }
            None => {
                self.index.insert(url.to_owned(), self.entries.len());
                self.entries.push(Entry {
                    url: url.to_owned(),
                    title: String::new(),
                    last_visit: now,
                    visits: 1,
                });
                // Prune in batches, so a full history does not sort on
                // every visit.
                if self.entries.len() > MAX_ENTRIES + MAX_ENTRIES / 8 {
                    self.prune(now);
                }
            }
        }
        true
    }

    /// The page at `url` reported its title. Returns whether it changed.
    pub fn set_title(&mut self, url: &str, title: &str) -> bool {
        let Some(&i) = self.index.get(url) else {
            return false;
        };
        let title = clean_title(title, url);
        let e = &mut self.entries[i];
        if e.title == title {
            return false;
        }
        e.title = title;
        true
    }

    pub fn remove(&mut self, url: &str) -> bool {
        let Some(i) = self.index.remove(url) else {
            return false;
        };
        self.entries.swap_remove(i);
        if let Some(moved) = self.entries.get(i) {
            self.index.insert(moved.url.clone(), i);
        }
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
    }

    /// Forget every page of the site `site` (as [`site_of`] gives it).
    /// False if there were none.
    pub fn remove_site(&mut self, site: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| site_of(&e.url) != site);
        if self.entries.len() == before {
            return false;
        }
        self.reindex();
        true
    }

    /// The sites visited most, most first, at most `limit`: the new-tab
    /// page. A site's pages add up, recent visits counting more; each
    /// site shows its front page if it was visited, else its best page.
    pub fn top_sites(&self, now: u64, limit: usize) -> Vec<&Entry> {
        // Site → (its score, its page to show, whether that is the front page).
        let mut sites: HashMap<String, (u64, &Entry, bool)> = HashMap::new();
        for e in &self.entries {
            let score = u64::from(e.visits) * recency_weight(e, now);
            let front = is_front_page(&e.url);
            sites
                .entry(site_of(&e.url))
                .and_modify(|(total, best, best_front)| {
                    *total += score;
                    let better = (front, score)
                        > (
                            *best_front,
                            u64::from(best.visits) * recency_weight(best, now),
                        );
                    if better {
                        (*best, *best_front) = (e, front);
                    }
                })
                .or_insert((score, e, front));
        }
        let ranked: Vec<(u64, &Entry)> = sites
            .into_values()
            .map(|(total, e, _)| (total, e))
            .collect();
        top_k(ranked, limit, |a, b| {
            b.0.cmp(&a.0).then(newest_first(a.1, b.1))
        })
        .into_iter()
        .map(|(_, e)| e)
        .collect()
    }

    /// Drop entries older than the age limit, then the least recently
    /// visited beyond the size limit.
    fn prune(&mut self, now: u64) {
        let oldest = now.saturating_sub(MAX_AGE_SECS);
        self.entries.retain(|e| e.last_visit >= oldest);
        self.entries = top_k(std::mem::take(&mut self.entries), MAX_ENTRIES, newest_first);
        self.reindex();
    }

    fn reindex(&mut self) {
        self.index = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.url.clone(), i))
            .collect();
    }

    /// The most recent visits that match `query`, newest first, at most
    /// `limit`: the history page.
    pub fn recent(&self, query: &Query, limit: usize) -> Vec<&Entry> {
        let hits = self
            .entries
            .iter()
            .filter(|e| query.score(&e.title, &e.url).is_some())
            .collect();
        top_k(hits, limit, |a, b| newest_first(a, b))
    }

    /// The best matches for the command bar, at most `limit`: how well the
    /// words match, then how often and how recently the page was visited.
    pub fn suggest(&self, query: &Query, now: u64, limit: usize) -> Vec<&Entry> {
        if query.is_empty() {
            return Vec::new();
        }
        let scored = self
            .entries
            .iter()
            .filter_map(|e| Some((rank(query.score(&e.title, &e.url)?, e, now), e)))
            .collect();
        top_k(scored, limit, |a, b| {
            b.0.cmp(&a.0).then(newest_first(a.1, b.1))
        })
        .into_iter()
        .map(|(_, e)| e)
        .collect()
    }
}

fn newest_first(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    b.last_visit
        .cmp(&a.last_visit)
        .then_with(|| a.url.cmp(&b.url))
}

/// Match quality first; frequent and recent visits break ties and lift
/// pages the user keeps going back to.
fn rank(score: u32, e: &Entry, now: u64) -> u32 {
    let age_days = now.saturating_sub(e.last_visit) / 86_400;
    let recency = match age_days {
        0 => 8,
        1..=6 => 4,
        7..=29 => 2,
        _ => 0,
    };
    score * 10 + e.visits.min(10) + recency
}

/// Recent visits count more toward a site's place on the new-tab page.
fn recency_weight(e: &Entry, now: u64) -> u64 {
    match now.saturating_sub(e.last_visit) / 86_400 {
        0..=3 => 4,
        4..=13 => 3,
        14..=44 => 2,
        _ => 1,
    }
}

/// What a page's site is called on the new-tab page: its host and port,
/// lower case, without `www.` (`https://www.a.example/b` → `a.example`).
pub fn site_of(url: &str) -> String {
    let authority = rb_core::url::authority(url).to_ascii_lowercase();
    match authority.strip_prefix("www.") {
        Some(rest) => rest.to_owned(),
        None => authority,
    }
}

/// `https://a.example/` and `https://a.example`, not `https://a.example/b`.
fn is_front_page(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find(['/', '?', '#']).map_or("", |i| &rest[i..]);
    path.is_empty() || path == "/"
}

fn recordable(url: &str) -> bool {
    rb_core::url::is_web(url) && url.len() <= MAX_URL_BYTES
}

/// A title as history and bookmarks keep it: one line, trimmed, bounded,
/// and empty when the page has none (Chromium then reports the address).
pub fn clean_title(title: &str, url: &str) -> String {
    let title = title.trim();
    if title == url {
        return String::new();
    }
    title
        .chars()
        .take(MAX_TITLE_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Encrypt and write the history.
pub fn save(path: &Path, history: &History, key: &Key) -> io::Result<()> {
    sealed::save(path, key, PURPOSE, &history.entries)
}

/// Read the history; an empty one when there is no file.
pub fn load(path: &Path, key: &Key, now: u64) -> Result<History, StoreError> {
    let entries: Vec<Entry> = sealed::load(path, key, PURPOSE, MAX_FILE_BYTES)?;
    Ok(History::from_entries(entries, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;
    const NOW: u64 = 1_800_000_000;

    #[test]
    fn visits_titles_and_removal() {
        let mut h = History::default();
        assert!(h.visit("https://a.example/", NOW));
        assert!(h.visit("https://b.example/", NOW + 1));
        assert!(h.visit("https://a.example/", NOW + 2));
        assert!(!h.visit("javascript:alert(1)", NOW));
        assert!(!h.visit("data:text/plain,x", NOW));
        assert!(!h.visit(&format!("https://a.example/{}", "x".repeat(3000)), NOW));
        let a = h.get("https://a.example/").unwrap();
        assert_eq!((a.visits, a.last_visit), (2, NOW + 2));
        assert!(h.set_title("https://a.example/", "  A page "));
        assert!(!h.set_title("https://a.example/", "A page"));
        assert!(!h.set_title("https://b.example/", "https://b.example/"));
        assert_eq!(h.get("https://a.example/").unwrap().title, "A page");
        assert_eq!(h.get("https://b.example/").unwrap().title, "");
        // Removing the first entry moves the last into its place.
        assert!(h.remove("https://a.example/"));
        assert!(!h.remove("https://a.example/"));
        assert_eq!(h.get("https://b.example/").unwrap().visits, 1);
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn top_sites_add_up_pages_and_prefer_front_pages() {
        let mut h = History::default();
        for _ in 0..3 {
            h.visit("https://www.video.example/watch?v=1", NOW);
        }
        h.visit("https://video.example/", NOW);
        h.visit("https://video.example/watch?v=2", NOW);
        // More visits, but long ago: recent visits count more.
        for _ in 0..5 {
            h.visit("https://old.example/a", NOW - 100 * DAY);
        }
        for _ in 0..3 {
            h.visit("https://docs.example/guide", NOW - DAY);
        }
        h.visit("https://docs.example/api", NOW);
        let top: Vec<&str> = h
            .top_sites(NOW, 10)
            .iter()
            .map(|e| e.url.as_str())
            .collect();
        assert_eq!(
            top,
            [
                "https://video.example/",
                "https://docs.example/guide",
                "https://old.example/a"
            ]
        );
        assert_eq!(h.top_sites(NOW, 1).len(), 1);
        assert_eq!(
            site_of("https://WWW.Video.example:8443/x"),
            "video.example:8443"
        );

        assert!(h.remove_site("video.example"));
        assert!(!h.remove_site("video.example"));
        assert_eq!(h.len(), 3);
        assert!(
            h.get("https://docs.example/api").is_some(),
            "the index still works"
        );
    }

    #[test]
    fn listing_and_suggestions() {
        let mut h = History::default();
        for (i, (url, title)) in [
            ("https://github.com/rust-lang/rust", "rust-lang/rust"),
            ("https://news.example/rust-2026", "Rust in 2026"),
            ("https://news.example/go", "Go news"),
        ]
        .into_iter()
        .enumerate()
        {
            h.visit(url, NOW + i as u64);
            h.set_title(url, title);
        }
        for _ in 0..5 {
            h.visit("https://github.com/rust-lang/rust", NOW - 10 * DAY);
        }
        let all = h.recent(&Query::new(""), 10);
        assert_eq!(all[0].url, "https://news.example/go");
        assert_eq!(all.len(), 3);
        let rust = h.recent(&Query::new("rust"), 1);
        assert_eq!(rust[0].url, "https://news.example/rust-2026");
        // The site's own name ranks first; frequent visits lift it further.
        let s = h.suggest(&Query::new("git"), NOW + 10, 5);
        assert_eq!(s[0].url, "https://github.com/rust-lang/rust");
        let s = h.suggest(&Query::new("rust"), NOW + 10, 5);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].url, "https://github.com/rust-lang/rust");
        assert!(h.suggest(&Query::new(""), NOW, 5).is_empty());
    }

    #[test]
    fn old_and_extra_entries_go() {
        let mut h = History::default();
        h.visit("https://old.example/", NOW - MAX_AGE_SECS - 1);
        // With the old one, the last visit goes one past the pruning point.
        for i in 0..MAX_ENTRIES + MAX_ENTRIES / 8 {
            h.visit(&format!("https://e{i}.example/"), NOW + i as u64);
        }
        assert_eq!(h.len(), MAX_ENTRIES);
        assert!(h.get("https://old.example/").is_none());
        assert!(h.get("https://e0.example/").is_none(), "least recent went");
        let last = format!("https://e{}.example/", MAX_ENTRIES + MAX_ENTRIES / 8 - 1);
        assert_eq!(h.get(&last).unwrap().visits, 1, "index rebuilt");
    }

    #[test]
    fn saved_encrypted() {
        let dir = std::env::temp_dir().join(format!("rb-hist-{}", std::process::id()));
        let path = dir.join("history.bin");
        let key = Key::generate();
        let mut h = History::default();
        h.visit("https://bank.example/statement?id=42", NOW);
        h.set_title("https://bank.example/statement?id=42", "Your statement");
        save(&path, &h, &key).unwrap();
        let raw = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        assert!(!raw.contains("bank.example") && !raw.contains("statement"));
        let back = load(&path, &key, NOW).unwrap();
        assert_eq!(
            back.get("https://bank.example/statement?id=42")
                .unwrap()
                .title,
            "Your statement"
        );
        // Too old by the time it is loaded.
        assert!(
            load(&path, &key, NOW + MAX_AGE_SECS + 1)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            load(&path, &Key::generate(), NOW),
            Err(StoreError::Sealed(_))
        ));
        assert!(load(&dir.join("none.bin"), &key, NOW).unwrap().is_empty());
        assert!(!format!("{back:?}").contains("bank"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
