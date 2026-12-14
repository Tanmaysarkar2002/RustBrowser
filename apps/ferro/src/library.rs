//! The browsing history and the bookmarks (ADR 0012), shared by every window
//! of the process. They live on CEF's UI thread, like the shells.
//!
//! Both are saved encrypted next to the session, with the session's key.
//! Without a key (no keychain, `--no-page-state`, `--no-session`) they stay
//! in memory for the run. A file that cannot be read is left alone, and
//! nothing is saved over it this run.
//!
//! Bookmarks are saved as soon as they change: each change is a choice the
//! user made. The history changes with every page, so it is saved at most
//! every `HISTORY_SAVE_INTERVAL`, and when the last window closes. Site
//! icons are saved with it; they go with the history when it is cleared.

use crate::ui::{self, LIBRARY_LIMIT, LibraryView, UiBookmark, UiLibraryPage, UiPage};
use rb_browser::PageChange;
use rb_session::bookmarks::{self, Bookmarks};
use rb_session::history::{self, History};
use rb_session::icons::{self, Icons};
use rb_session::search::Query;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, warn};

const HISTORY_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Most-visited sites and bookmarks on the new-tab page, each.
const NEW_TAB_TILES: usize = 8;

thread_local! {
    static LIBRARY: RefCell<Library> = RefCell::new(Library::default());
}

/// Run `f` on the library.
pub fn with<R>(f: impl FnOnce(&mut Library) -> R) -> R {
    LIBRARY.with(|l| f(&mut l.borrow_mut()))
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Default)]
pub struct Library {
    pub history: History,
    pub bookmarks: Bookmarks,
    icons: Icons,
    key: Option<rb_vault::Key>,
    /// Where each is saved; `None` keeps it in memory.
    history_file: Option<PathBuf>,
    bookmarks_file: Option<PathBuf>,
    icons_file: Option<PathBuf>,
    history_dirty: bool,
    icons_dirty: bool,
    history_saved: Option<Instant>,
    /// Bumped by every change, so pages rebuild only what changed.
    revision: u64,
    /// Bumped when an icon is added, and when icons are removed.
    icons_revision: u64,
    icons_removed: u64,
}

impl Library {
    /// Load both from `dir` with `key`. Call once, before the first window.
    pub fn load(dir: &Path, key: rb_vault::Key) -> Self {
        let now = now_secs();
        let history_path = dir.join("history.bin");
        let bookmarks_path = dir.join("bookmarks.bin");
        let icons_path = dir.join("icons.bin");
        let (history, history_file) = match history::load(&history_path, &key, now) {
            Ok(h) => (h, Some(history_path)),
            Err(e) => {
                warn!(error = %e, "history not loaded; this run's history stays in memory");
                (History::default(), None)
            }
        };
        let (bookmarks, bookmarks_file) = match bookmarks::load(&bookmarks_path, &key) {
            Ok(b) => (b, Some(bookmarks_path)),
            Err(e) => {
                warn!(error = %e, "bookmarks not loaded; this run's bookmarks stay in memory");
                (Bookmarks::default(), None)
            }
        };
        let (icons, icons_file) = match icons::load(&icons_path, &key) {
            Ok(i) => (i, Some(icons_path)),
            Err(e) => {
                warn!(error = %e, "site icons not loaded; this run's icons stay in memory");
                (Icons::default(), None)
            }
        };
        debug!(
            pages = history.len(),
            bookmarks = bookmarks.items().len(),
            icons = icons.len(),
            "library loaded"
        );
        Self {
            history,
            bookmarks,
            icons,
            key: Some(key),
            history_file,
            bookmarks_file,
            icons_file,
            ..Self::default()
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// History and bookmarks are saved across restarts.
    pub fn saved(&self) -> bool {
        self.key.is_some() && self.history_file.is_some() && self.bookmarks_file.is_some()
    }

    /// Record what a (non-private) window's pages did.
    pub fn record(&mut self, pages: &[PageChange]) {
        let now = now_secs();
        let mut changed = false;
        for change in pages {
            changed |= match change {
                PageChange::Visit { url } => self.history.visit(url, now),
                PageChange::Title { url, title } => self.history.set_title(url, title),
            };
        }
        if changed {
            self.history_dirty = true;
            self.revision += 1;
        }
    }

    pub fn remove_page(&mut self, url: &str) {
        if self.history.remove(url) {
            self.history_changed_now();
        }
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.icons.clear();
        self.icons_removed_now();
        self.history_changed_now();
    }

    /// The site's icon (`data:` URL), keyed as [`icons::site_key`].
    pub fn icon(&self, site: &str) -> Option<&str> {
        self.icons.get(site)
    }

    /// Whether the site's icon should be fetched.
    pub fn needs_icon(&self, site: &str) -> bool {
        self.icons.needs(site, now_secs())
    }

    /// Keep a fetched icon; saved with the history.
    pub fn set_icon(&mut self, site: &str, png: &[u8]) {
        if self.icons.set(site, png, now_secs()) {
            self.icons_dirty = true;
            self.icons_revision += 1;
        }
    }

    /// (added, removed) revisions, so windows send pages what changed.
    pub fn icons_revision(&self) -> (u64, u64) {
        (self.icons_revision, self.icons_removed)
    }

    fn icons_removed_now(&mut self) {
        self.icons_revision += 1;
        self.icons_removed += 1;
        self.icons_dirty = true;
        self.save_icons();
    }

    fn save_icons(&mut self) {
        if !self.icons_dirty {
            return;
        }
        self.icons_dirty = false;
        if let (Some(path), Some(key)) = (&self.icons_file, &self.key) {
            match icons::save(path, &self.icons, key) {
                Ok(()) => debug!(icons = self.icons.len(), "site icons saved"),
                Err(e) => warn!(error = %e, "could not save the site icons"),
            }
        }
    }

    /// The user removed history: save at once, so it is gone from disk too.
    fn history_changed_now(&mut self) {
        self.revision += 1;
        self.history_dirty = true;
        self.save_history(true);
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.find(url).is_some()
    }

    /// Bookmark `url`, or remove its bookmark. Returns whether it is now
    /// bookmarked.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        let on = match self.bookmarks.find(url).map(|b| b.id) {
            Some(id) => {
                self.bookmarks.remove(id);
                false
            }
            None => self.bookmarks.add(url, title, now_secs()).is_some(),
        };
        self.bookmarks_changed();
        on
    }

    pub fn remove_bookmark(&mut self, id: u64) {
        if self.bookmarks.remove(id).is_some() {
            self.bookmarks_changed();
        }
    }

    pub fn rename_bookmark(&mut self, id: u64, title: &str) {
        if self.bookmarks.rename(id, title) {
            self.bookmarks_changed();
        }
    }

    fn bookmarks_changed(&mut self) {
        self.revision += 1;
        if let (Some(path), Some(key)) = (&self.bookmarks_file, &self.key) {
            match bookmarks::save(path, &self.bookmarks, key) {
                Ok(()) => debug!(bookmarks = self.bookmarks.items().len(), "bookmarks saved"),
                Err(e) => warn!(error = %e, "could not save the bookmarks"),
            }
        }
    }

    /// Save the history and icons if they changed, at most every
    /// `HISTORY_SAVE_INTERVAL` unless `now`.
    pub fn save_history(&mut self, now: bool) {
        if !(self.history_dirty || self.icons_dirty)
            || (!now
                && self
                    .history_saved
                    .is_some_and(|t| t.elapsed() < HISTORY_SAVE_INTERVAL))
        {
            return;
        }
        self.history_saved = Some(Instant::now());
        self.save_icons();
        if !std::mem::take(&mut self.history_dirty) {
            return;
        }
        if let (Some(path), Some(key)) = (&self.history_file, &self.key) {
            match history::save(path, &self.history, key) {
                Ok(()) => debug!(pages = self.history.len(), "history saved"),
                Err(e) => warn!(error = %e, "could not save the history"),
            }
        }
    }

    /// Forget every visit to a site (the new-tab page's remove button).
    pub fn remove_site(&mut self, site: &str) {
        if self.icons.remove(rb_core::url::host(site)) {
            self.icons_removed_now();
        }
        if self.history.remove_site(site) {
            self.history_changed_now();
        }
    }

    /// What the new-tab page shows: the most visited sites (none in a
    /// private window) and the newest bookmarks.
    pub fn new_tab_page(&self, private: bool, now: u64) -> (Vec<ui::UiTile>, Vec<ui::UiTile>) {
        let top = if private {
            Vec::new()
        } else {
            self.history
                .top_sites(now, NEW_TAB_TILES)
                .into_iter()
                .map(|e| ui::UiTile {
                    url: e.url.clone(),
                    title: e.title.clone(),
                    host: ui::host_of(&e.url),
                    site: Some(history::site_of(&e.url)),
                })
                .collect()
        };
        let bookmarks = self
            .bookmarks
            .items()
            .iter()
            .rev()
            .take(NEW_TAB_TILES)
            .map(|b| ui::UiTile {
                url: b.url.clone(),
                title: b.title.clone(),
                host: ui::host_of(&b.url),
                site: None,
            })
            .collect();
        (top, bookmarks)
    }

    /// What the library page shows for `view` and search `q`. A private
    /// window gets no history.
    pub fn page(&self, view: LibraryView, q: &str, private: bool) -> UiLibraryPage {
        let query = Query::new(q);
        let history = if private || view != LibraryView::History {
            Vec::new()
        } else {
            self.history
                .recent(&query, LIBRARY_LIMIT)
                .into_iter()
                .map(|e| UiPage {
                    url: e.url.clone(),
                    title: e.title.clone(),
                    host: ui::host_of(&e.url),
                    time: e.last_visit,
                    visits: e.visits,
                })
                .collect()
        };
        let bookmarks = if view == LibraryView::Bookmarks {
            self.bookmarks
                .search(&query, LIBRARY_LIMIT)
                .into_iter()
                .map(|b| UiBookmark {
                    id: b.id,
                    url: b.url.clone(),
                    title: b.title.clone(),
                    host: ui::host_of(&b.url),
                    added: b.added,
                })
                .collect()
        } else {
            Vec::new()
        };
        UiLibraryPage {
            private,
            view,
            saved: self.saved(),
            q: q.to_owned(),
            history,
            history_total: if private { 0 } else { self.history.len() },
            bookmarks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(url: &str) -> PageChange {
        PageChange::Visit { url: url.into() }
    }

    #[test]
    fn records_lists_and_bookmarks_in_memory() {
        let mut l = Library::default();
        assert!(!l.saved());
        l.record(&[
            visit("https://a.example/"),
            PageChange::Title {
                url: "https://a.example/".into(),
                title: "Alpha".into(),
            },
            visit("data:text/html,x"),
        ]);
        let r = l.revision();
        l.record(&[visit("javascript:void(0)")]);
        assert_eq!(l.revision(), r, "nothing recorded, nothing changed");
        let page = l.page(LibraryView::History, "", false);
        assert_eq!(page.history.len(), 1);
        assert_eq!(page.history[0].title, "Alpha");
        assert_eq!(page.history[0].host, "a.example");
        assert!(l.page(LibraryView::History, "", true).history.is_empty());
        assert!(
            l.page(LibraryView::History, "beta", false)
                .history
                .is_empty()
        );

        assert!(l.toggle_bookmark("https://a.example/", "Alpha"));
        assert!(l.is_bookmarked("https://a.example/"));
        let id = l.page(LibraryView::Bookmarks, "", true).bookmarks[0].id;
        l.rename_bookmark(id, "  First\nsite ");
        assert_eq!(l.bookmarks.items()[0].title, "First site");
        assert!(!l.toggle_bookmark("https://a.example/", ""));
        assert!(!l.toggle_bookmark("file:///etc/passwd", ""));

        l.remove_page("https://a.example/");
        assert!(l.history.is_empty());
    }

    #[test]
    fn new_tab_page_shows_top_sites_and_bookmarks() {
        let mut l = Library::default();
        l.record(&[
            visit("https://www.a.example/"),
            visit("https://b.example/x"),
        ]);
        l.toggle_bookmark("https://c.example/", "C");
        let (top, marks) = l.new_tab_page(false, now_secs());
        assert_eq!(top.len(), 2);
        assert!(top.iter().any(|t| t.site.as_deref() == Some("a.example")));
        assert_eq!(marks[0].title, "C");
        let (top, marks) = l.new_tab_page(true, now_secs());
        assert!(top.is_empty(), "a private window shows no history");
        assert_eq!(marks.len(), 1);
        l.set_icon("a.example", b"\x89PNG\r\n\x1a\n");
        l.remove_site("a.example");
        assert_eq!(l.new_tab_page(false, now_secs()).0.len(), 1);
        assert!(l.icon("a.example").is_none(), "its icon goes too");
    }

    #[test]
    fn saves_encrypted_and_reloads() {
        let dir = std::env::temp_dir().join(format!("ferro-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = rb_vault::Key::generate();
        let mut l = Library::load(&dir, key.clone());
        assert!(l.saved());
        l.record(&[visit("https://clinic.example/results")]);
        l.toggle_bookmark("https://clinic.example/book", "Book a visit");
        let png = b"\x89PNG\r\n\x1a\nicon";
        l.set_icon("clinic.example", png);
        l.save_history(false);
        let back = Library::load(&dir, key.clone());
        assert_eq!(back.history.len(), 1);
        assert!(back.icon("clinic.example").is_some());
        assert!(!back.needs_icon("clinic.example"));
        assert_eq!(back.bookmarks.items().len(), 1);
        // Removal reaches the disk at once.
        let removed = l.icons_revision().1;
        l.clear_history();
        assert_eq!(l.icons_revision().1, removed + 1);
        let back = Library::load(&dir, key.clone());
        assert!(back.history.is_empty());
        assert!(
            back.icon("clinic.example").is_none(),
            "icons go with the history"
        );
        // A key that cannot open the files: in memory, files untouched.
        let other = Library::load(&dir, rb_vault::Key::generate());
        assert!(!other.saved());
        assert_eq!(Library::load(&dir, key).bookmarks.items().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
