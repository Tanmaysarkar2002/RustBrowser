//! Ad blocking's filter lists: EasyList and EasyPrivacy.
//!
//! They are not shipped with Ferro (they are maintained, and licensed, by
//! the EasyList authors). Ferro fetches them into the profile folder over
//! Chromium's network stack, anonymously, refreshes them when they are more
//! than four days old (the lists' own `! Expires: 4 days`), and compiles
//! them off the UI thread. `--filter-lists` replaces all of this, for tests.

use rb_privacy::PrivacyEngine;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

/// File name in the profile's `filter-lists` folder, and where it comes from.
pub const LISTS: [(&str, &str); 2] = [
    (
        "easylist.txt",
        "https://raw.githubusercontent.com/easylist/easylist/gh-pages/easylist.txt",
    ),
    (
        "easyprivacy.txt",
        "https://raw.githubusercontent.com/easylist/easylist/gh-pages/easyprivacy.txt",
    ),
];

/// Lists older than this are fetched again.
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 60 * 60);

/// Where the lists stand, for the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ListStatus {
    /// None saved, and none being fetched.
    Missing,
    /// Being fetched, with none to block with yet.
    Fetching,
    /// Saved; `updated` is when, in Unix seconds.
    Ready { updated: u64 },
    /// The last fetch failed, with none to block with.
    Failed,
    /// Given with `--filter-lists`.
    CommandLine,
}

struct Lists {
    /// `None` without a profile folder: fetched lists stay in memory.
    dir: Option<PathBuf>,
    privacy: Arc<PrivacyEngine>,
    from_command_line: bool,
}

static LISTS_STATE: OnceLock<Lists> = OnceLock::new();
static STATUS: Mutex<ListStatus> = Mutex::new(ListStatus::Missing);
/// A fetch is running (so a second is not started).
static FETCHING: Mutex<bool> = Mutex::new(false);
/// Saved lists being compiled at startup.
static LOADING: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn set_status(status: ListStatus) {
    if let Ok(mut s) = STATUS.lock() {
        *s = status;
    }
}

pub fn status() -> ListStatus {
    STATUS.lock().map_or(ListStatus::Missing, |s| *s)
}

/// Blocking is on and has rules.
pub fn active() -> bool {
    LISTS_STATE.get().is_some_and(|l| l.privacy.is_active())
}

/// Turn blocking on or off everywhere; turning it on fetches lists that
/// are missing or old.
pub fn set_enabled(on: bool) {
    if let Some(l) = LISTS_STATE.get() {
        l.privacy.set_enabled(on);
    }
    if on {
        refresh(false);
    }
}

/// Set up blocking with `privacy`, which has rules already when the lists
/// came from the command line. Otherwise saved lists in `dir` are loaded
/// (compiled in the background). Fetching waits for [`refresh`], once
/// CEF is running.
pub fn init(dir: Option<PathBuf>, privacy: Arc<PrivacyEngine>, from_command_line: bool, on: bool) {
    privacy.set_enabled(on);
    if from_command_line {
        set_status(ListStatus::CommandLine);
    } else if let Some(updated) = dir.as_deref().and_then(saved_at) {
        set_status(ListStatus::Ready { updated });
        let (dir, engine) = (dir.clone(), privacy.clone());
        let loading = std::thread::spawn(move || {
            if let Some(texts) = dir.as_deref().and_then(read_saved) {
                compile_into(&engine, &texts);
            }
        });
        if let Ok(mut slot) = LOADING.lock() {
            *slot = Some(loading);
        }
    }
    let _ = LISTS_STATE.set(Lists {
        dir,
        privacy,
        from_command_line,
    });
}

/// Wait for the saved lists to finish compiling, when blocking is on, so
/// the tabs restored at startup are not loaded before the rules. The
/// compile runs while CEF starts, so this waits only for what is left.
pub fn wait_for_saved() {
    let loading = LOADING.lock().ok().and_then(|mut slot| slot.take());
    if let Some(loading) = loading {
        if LISTS_STATE.get().is_some_and(|l| l.privacy.is_enabled()) {
            let _ = loading.join();
        }
    }
}

/// When all the lists in `dir` were saved (the oldest), if they all are.
fn saved_at(dir: &Path) -> Option<u64> {
    LISTS
        .iter()
        .map(|(name, _)| {
            let modified = std::fs::metadata(dir.join(name)).ok()?.modified().ok()?;
            Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs())
        })
        .collect::<Option<Vec<u64>>>()?
        .into_iter()
        .min()
}

fn read_saved(dir: &Path) -> Option<Vec<String>> {
    LISTS
        .iter()
        .map(|(name, _)| std::fs::read_to_string(dir.join(name)).ok())
        .collect()
}

fn compile_into(privacy: &PrivacyEngine, texts: &[String]) {
    let started = std::time::Instant::now();
    privacy.replace_engine(rb_privacy::compile(texts.iter().map(String::as_str)));
    info!(lists = texts.len(), elapsed = ?started.elapsed(), "ad blocking rules loaded");
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The lists should be fetched now.
fn needs_fetch(status: ListStatus, now: u64, force: bool) -> bool {
    match status {
        ListStatus::CommandLine => false,
        ListStatus::Ready { updated } => force || now.saturating_sub(updated) >= MAX_AGE.as_secs(),
        ListStatus::Missing | ListStatus::Failed | ListStatus::Fetching => true,
    }
}

/// A filter list, not an error page or a captive portal's login page.
fn looks_like_filter_list(body: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with("[Adblock Plus") && text.lines().count() > 100
}

/// Fetch the lists if blocking is on and they are missing or old (or with
/// `force`, whatever their age). Call on the UI thread, once CEF runs.
pub fn refresh(force: bool) {
    let Some(lists) = LISTS_STATE.get() else {
        return;
    };
    if lists.from_command_line
        || !lists.privacy.is_enabled()
        || !needs_fetch(status(), now_secs(), force)
    {
        return;
    }
    {
        let Ok(mut fetching) = FETCHING.lock() else {
            return;
        };
        if *fetching {
            return;
        }
        *fetching = true;
    }
    if !lists.privacy.has_rules() {
        set_status(ListStatus::Fetching);
    }
    info!("fetching filter lists");
    let results: Results = Arc::new(Mutex::new(vec![None; LISTS.len()]));
    for (i, (_, url)) in LISTS.iter().enumerate() {
        let shared = results.clone();
        let started = rb_engine_cef::fetch::fetch(url, move |r| record(&shared, i, r));
        if !started {
            warn!(url, "could not start fetching a filter list");
            record(&results, i, Err("not started".into()));
        }
    }
}

/// One result per list, as they arrive.
type Results = Arc<Mutex<Vec<Option<Result<Vec<u8>, String>>>>>;

/// Keep list `i`'s result; once all are in, go on with them.
fn record(results: &Results, i: usize, result: Result<Vec<u8>, String>) {
    let all = {
        let Ok(mut all) = results.lock() else { return };
        let Some(slot) = all.get_mut(i) else { return };
        *slot = Some(result);
        if !all.iter().all(Option::is_some) {
            return;
        }
        std::mem::take(&mut *all)
    };
    fetched(all.into_iter().flatten().collect());
}

/// Both fetches finished: save and load the lists if they are good.
fn fetched(results: Vec<Result<Vec<u8>, String>>) {
    if let Ok(mut f) = FETCHING.lock() {
        *f = false;
    }
    let Some(lists) = LISTS_STATE.get() else {
        return;
    };
    let mut texts = Vec::with_capacity(results.len());
    for (result, (name, _)) in results.into_iter().zip(LISTS) {
        match result {
            Ok(body) if looks_like_filter_list(&body) => {
                texts.push(String::from_utf8(body).unwrap_or_default());
            }
            Ok(_) => warn!(name, "fetched filter list is not a filter list"),
            Err(e) => warn!(name, error = %e, "could not fetch filter list"),
        }
    }
    if texts.len() != LISTS.len() {
        // Keep blocking with the lists already loaded, if any.
        if !lists.privacy.has_rules() {
            set_status(ListStatus::Failed);
        }
        return;
    }
    if let Some(dir) = &lists.dir {
        if let Err(e) = save(dir, &texts) {
            warn!(error = %e, "could not save filter lists");
        }
    }
    set_status(ListStatus::Ready {
        updated: now_secs(),
    });
    let privacy = lists.privacy.clone();
    std::thread::spawn(move || compile_into(&privacy, &texts));
}

/// Write each list next to its final name, then rename: a crash never
/// leaves half a list.
fn save(dir: &Path, texts: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for ((name, _), text) in LISTS.iter().zip(texts) {
        let tmp = dir.join(format!("{name}.new"));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, dir.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_when_missing_failed_or_old() {
        let day = 24 * 60 * 60;
        let now = 100 * day;
        assert!(needs_fetch(ListStatus::Missing, now, false));
        assert!(needs_fetch(ListStatus::Failed, now, false));
        assert!(!needs_fetch(
            ListStatus::Ready {
                updated: now - 3 * day
            },
            now,
            false
        ));
        assert!(needs_fetch(
            ListStatus::Ready {
                updated: now - 4 * day
            },
            now,
            false
        ));
        assert!(
            needs_fetch(ListStatus::Ready { updated: now }, now, true),
            "forced"
        );
        assert!(!needs_fetch(ListStatus::CommandLine, now, true));
        // Lists dated in the future (the clock changed) wait, without panicking.
        assert!(!needs_fetch(
            ListStatus::Ready { updated: now + day },
            now,
            false
        ));
    }

    #[test]
    fn only_real_lists_are_accepted() {
        let mut list = String::from("[Adblock Plus 2.0]\n! Title: EasyList\n");
        for i in 0..200 {
            list.push_str(&format!("||ads{i}.example^\n"));
        }
        assert!(looks_like_filter_list(list.as_bytes()));
        assert!(
            looks_like_filter_list(format!("\u{feff}{list}").as_bytes()),
            "BOM"
        );
        assert!(!looks_like_filter_list(
            b"<html><body>Sign in to the Wi-Fi</body></html>"
        ));
        assert!(
            !looks_like_filter_list(b"[Adblock Plus 2.0]\n||a^\n"),
            "truncated"
        );
        assert!(!looks_like_filter_list(&[0xff, 0xfe, 0x00]));
    }

    #[test]
    fn saved_lists_round_trip() {
        let dir = std::env::temp_dir().join(format!("ferro-lists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(saved_at(&dir), None);
        save(&dir, &["a".into(), "b".into()]).unwrap();
        let at = saved_at(&dir).unwrap();
        assert!(now_secs().abs_diff(at) < 60);
        assert_eq!(read_saved(&dir).unwrap(), ["a", "b"]);
        std::fs::remove_file(dir.join(LISTS[1].0)).unwrap();
        assert_eq!(saved_at(&dir), None, "all lists or none");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
