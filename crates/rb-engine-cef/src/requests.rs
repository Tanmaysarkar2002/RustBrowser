//! Downloads and permission prompts in CEF (ADR 0011): the handlers, and the
//! per-window state the shell reads to show them.
//!
//! CEF's callback objects are not `Send`, so they cannot live in `Shared`.
//! Both handlers run on the browser UI thread, as does the shell, so the
//! state lives in a UI-thread `thread_local`, one entry per window.
//! Callbacks into CEF are always made after that state is released: CEF can
//! call a handler back from inside `cont` or `cancel`.

use crate::Shared;
use crate::WindowKey;
use crate::downloads::{self, Download, DownloadList, DownloadState};
use crate::permissions::{self, Decisions, Kind};
use cef::*;
use rb_core::TabId;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{debug, info, warn};

/// A permission request waiting for the user.
struct Pending {
    id: u64,
    tab: TabId,
    origin: String,
    kinds: Vec<Kind>,
    reply: Reply,
}

enum Reply {
    Prompt {
        prompt_id: u64,
        callback: PermissionPromptCallback,
    },
    Media {
        mask: u32,
        callback: MediaAccessCallback,
    },
}

impl Reply {
    /// Call CEF. Never while `REQUESTS` is borrowed.
    fn answer(self, allow: bool) {
        match self {
            Reply::Prompt { callback, .. } => callback.cont(if allow {
                PermissionRequestResult::ACCEPT
            } else {
                PermissionRequestResult::DENY
            }),
            Reply::Media { mask, callback } => {
                if allow {
                    // getUserMedia requires exactly the requested mask.
                    callback.cont(mask);
                } else {
                    callback.cancel();
                }
            }
        }
    }
}

#[derive(Default)]
struct WindowRequests {
    downloads: DownloadList,
    /// Handles of downloads in progress or failed (a failed download can
    /// be resumed): cancel, pause, resume.
    cancels: HashMap<u32, DownloadItemCallback>,
    /// Downloads whose place the user picked in the save dialog: written
    /// there directly, by Chromium, with no partial file of Ferro's.
    chosen: HashSet<u32>,
    prompts: Vec<Pending>,
    decisions: Decisions,
    next_id: u64,
}

thread_local! {
    /// Show the save dialog for each download ("Ask where to save").
    static ASK_WHERE: Cell<bool> = const { Cell::new(false) };
    static REQUESTS: RefCell<HashMap<WindowKey, WindowRequests>> = RefCell::new(HashMap::new());
}

fn with<R>(window: WindowKey, f: impl FnOnce(&mut WindowRequests) -> R) -> R {
    REQUESTS.with(|r| f(r.borrow_mut().entry(window).or_default()))
}

/// Like `with`, for a window that may already be closed: CEF can report on
/// a download after its window is gone, and that must not bring the
/// window's state back.
fn with_open<R>(window: WindowKey, f: impl FnOnce(&mut WindowRequests) -> R) -> Option<R> {
    REQUESTS.with(|r| r.borrow_mut().get_mut(&window).map(f))
}

/// What the toolbar shows for a pending request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub id: u64,
    /// The requesting site, as shown ("meet.example", "http://10.0.0.2").
    pub site: String,
    /// "use your camera and microphone".
    pub text: String,
    /// Permission keys, for the icon.
    pub kinds: Vec<&'static str>,
}

/// The first request waiting for `tab`, if any.
pub fn prompt_for(window: WindowKey, tab: TabId) -> Option<Prompt> {
    with(window, |w| {
        w.prompts.iter().find(|p| p.tab == tab).map(|p| Prompt {
            id: p.id,
            site: permissions::display_origin(&p.origin),
            text: permissions::describe(&p.kinds),
            kinds: p.kinds.iter().map(|k| k.key()).collect(),
        })
    })
}

/// The user answered request `id`. The decision holds for the rest of the
/// window's life; other requests it settles are answered too.
pub fn answer(window: WindowKey, id: u64, allow: bool) {
    let replies = with(window, |w| {
        let Some(i) = w.prompts.iter().position(|p| p.id == id) else {
            return Vec::new();
        };
        let p = w.prompts.remove(i);
        info!(allow, kinds = ?p.kinds, "permission answered");
        w.decisions.record(&p.origin, &p.kinds, allow);
        let mut replies = vec![(p.reply, allow)];
        // Others from the same site that this settles.
        let mut i = 0;
        while i < w.prompts.len() {
            let q = &w.prompts[i];
            match w.decisions.lookup(&q.origin, &q.kinds) {
                Some(a) => replies.push((w.prompts.remove(i).reply, a)),
                None => i += 1,
            }
        }
        replies
    });
    for (reply, allow) in replies {
        reply.answer(allow);
    }
}

/// Refuse a closing tab's requests.
pub fn drop_tab(window: WindowKey, tab: TabId) {
    let replies: Vec<Reply> = with(window, |w| {
        let (gone, keep) = std::mem::take(&mut w.prompts)
            .into_iter()
            .partition(|p| p.tab == tab);
        w.prompts = keep;
        gone.into_iter().map(|p: Pending| p.reply).collect()
    });
    for reply in replies {
        reply.answer(false);
    }
}

/// Forget the window's decisions for a site.
pub fn forget_site(window: WindowKey, host: &str) -> usize {
    with(window, |w| w.decisions.forget_host(host))
}

/// The window is closing: refuse what is pending and forget the rest.
pub fn drop_window(window: WindowKey) {
    let state = REQUESTS.with(|r| r.borrow_mut().remove(&window));
    if let Some(state) = state {
        for p in state.prompts {
            p.reply.answer(false);
        }
        // A download still running when its window closes (or Ferro quits)
        // is cancelled, which deletes the partial file. Left alone, Chromium
        // would leave a truncated file under the final name, which looks
        // like a finished download.
        for callback in state.cancels.into_values() {
            callback.cancel();
        }
    }
}

pub fn downloads(window: WindowKey) -> Vec<Download> {
    with(window, |w| w.downloads.items.clone())
}

pub fn download_path(window: WindowKey, id: u32) -> Option<PathBuf> {
    with(window, |w| w.downloads.path_of(id).map(PathBuf::from))
}

fn callback(window: WindowKey, id: u32) -> Option<DownloadItemCallback> {
    with(window, |w| w.cancels.get(&id).cloned())
}

pub fn cancel_download(window: WindowKey, id: u32) {
    if let Some(callback) = callback(window, id) {
        callback.cancel();
    }
}

pub fn pause_download(window: WindowKey, id: u32) {
    if let Some(callback) = callback(window, id) {
        callback.pause();
    }
}

/// Resume a paused download, or a failed one where Chromium can (the server
/// must support ranges; otherwise it starts over).
pub fn resume_download(window: WindowKey, id: u32) -> bool {
    match callback(window, id) {
        Some(callback) => {
            callback.resume();
            true
        }
        None => false,
    }
}

pub fn clear_downloads(window: WindowKey) {
    with(window, |w| w.downloads.clear_finished());
}

/// Take a finished download off the window's list (the file stays).
pub fn remove_download(window: WindowKey, id: u32) -> bool {
    let removed = with(window, |w| w.downloads.remove(id));
    // A failed download's partial file goes with it.
    if removed {
        if let Some(callback) = with(window, |w| w.cancels.remove(&id)) {
            callback.cancel();
        }
    }
    removed
}

/// Downloads still running in the window (paused ones included).
pub fn running_downloads(window: WindowKey) -> usize {
    with_open(window, |w| {
        w.downloads
            .items
            .iter()
            .filter(|d| d.state == DownloadState::InProgress)
            .count()
    })
    .unwrap_or(0)
}

/// Show the save dialog for each new download, in every window.
pub fn set_ask_where_to_save(ask: bool) {
    ASK_WHERE.with(|a| a.set(ask));
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The completed partial file takes its final name, and the file is marked
/// as downloaded. Returns where it ended up.
fn finish_file(window: WindowKey, id: u32, written: &Path, wanted: &Path) -> PathBuf {
    let path = if written == wanted {
        wanted.to_path_buf()
    } else {
        let free = |p: &Path| with(window, |w| w.downloads.is_free(p, id));
        match downloads::finish(written, wanted, free) {
            Ok(path) => path,
            Err(e) => {
                warn!(error = %e, id, "could not rename the finished download");
                written.to_path_buf()
            }
        }
    };
    if let Err(e) = downloads::mark_downloaded(&path) {
        warn!(error = %e, id, "could not mark the download as from the internet");
    }
    path
}

fn notify(shared: &Shared) {
    (shared.on_reply)(shared.window);
}

wrap_download_handler! {
    pub(crate) struct TabDownloads {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl DownloadHandler {
        // CEF's C++ default allows every download; the Rust binding's
        // default answers 0, which refuses them all before
        // `on_before_download` is reached. Files go to the downloads
        // folder and are never opened, as in Chrome.
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> i32 {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            let (Some(item), Some(callback)) = (download_item, callback) else { return 0 };
            let dir = downloads::download_dir();
            if let Err(e) = std::fs::create_dir_all(&dir) {
                // Returning 0 cancels the download (Alloy style).
                warn!(error = %e, "no downloads folder; download cancelled");
                return 0;
            }
            let suggested = suggested_name.map(|s| s.to_string()).unwrap_or_default();
            let window = self.shared.window;
            let id = item.id();
            let ask = ASK_WHERE.with(Cell::get);
            let path = with(window, |w| {
                let path = w.downloads.reserve(&dir, &suggested);
                if ask {
                    w.chosen.insert(id);
                }
                w.downloads.update(Download {
                    id,
                    path: path.clone(),
                    url: CefString::from(&item.url()).to_string(),
                    started: now_secs(),
                    received: 0,
                    total: (item.total_bytes() > 0).then_some(item.total_bytes()),
                    state: DownloadState::InProgress,
                    paused: false,
                });
                path
            });
            debug!(tab = %self.tab, id, ask, "download starting");
            // Asked: the dialog proposes the free name, and the user's
            // choice is final. Otherwise the file is written under a partial
            // name and renamed once complete.
            let target = if ask { path } else { downloads::partial(&path) };
            callback.cont(Some(&CefString::from(target.to_string_lossy().as_ref())), i32::from(ask));
            notify(&self.shared);
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = item.id();
            let state = if item.is_complete() != 0 {
                DownloadState::Complete
            } else if item.is_canceled() != 0 {
                DownloadState::Cancelled
            } else if item.is_interrupted() != 0 {
                DownloadState::Failed
            } else {
                DownloadState::InProgress
            };
            let total = item.total_bytes();
            let received = item.received_bytes();
            let paused = item.is_paused() != 0;
            let written = PathBuf::from(CefString::from(&item.full_path()).to_string());
            let window = self.shared.window;
            // Updates before `on_before_download` have no path yet, and a
            // finished download is already final.
            let known = with_open(window, |w| {
                let d = w.downloads.items.iter().find(|d| d.id == id)?;
                let open = matches!(d.state, DownloadState::InProgress | DownloadState::Failed);
                Some((d.path.clone(), w.chosen.contains(&id), open))
            })
            .flatten();
            let Some((mut path, chosen, open)) = known else { return };
            if chosen && !written.as_os_str().is_empty() {
                // Wherever the user saved it.
                path = written.clone();
            }
            if state == DownloadState::Complete && open {
                path = finish_file(window, id, &written, &path);
            }
            let changed = with_open(window, |w| {
                match (state, callback) {
                    (DownloadState::InProgress | DownloadState::Failed, Some(cb)) => {
                        w.cancels.insert(id, cb.clone());
                    }
                    (DownloadState::InProgress | DownloadState::Failed, None) => {}
                    _ => {
                        w.cancels.remove(&id);
                        w.chosen.remove(&id);
                    }
                }
                w.downloads.set_path(id, path.clone());
                w.downloads.update(Download {
                    id,
                    path,
                    url: String::new(),
                    started: 0,
                    received,
                    total: (total > 0).then_some(total),
                    state,
                    paused,
                })
            });
            if changed == Some(true) {
                if state != DownloadState::InProgress {
                    info!(id, ?state, "download finished");
                }
                notify(&self.shared);
            }
        }
    }
}

wrap_permission_handler! {
    pub(crate) struct TabPermissions {
        tab: TabId,
        shared: Arc<Shared>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> i32 {
            let Some(callback) = callback else { return 0 };
            let Some(kinds) = permissions::media_kinds(requested_permissions) else {
                // Screen capture: refused (Alloy's default).
                debug!(mask = requested_permissions, "media request refused");
                return 0;
            };
            let origin = requesting_origin.map(|s| s.to_string()).unwrap_or_default();
            self.ask(origin, kinds, Reply::Media { mask: requested_permissions, callback: callback.clone() });
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> i32 {
            let Some(callback) = callback else { return 0 };
            let Some(kinds) = permissions::prompt_kinds(requested_permissions) else {
                debug!(mask = requested_permissions, "permission refused without asking");
                callback.cont(PermissionRequestResult::DENY);
                return 1;
            };
            let origin = requesting_origin.map(|s| s.to_string()).unwrap_or_default();
            self.ask(origin, kinds, Reply::Prompt { prompt_id, callback: callback.clone() });
            1
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            _result: PermissionRequestResult,
        ) {
            // The page navigated or closed: the callback is spent.
            let removed = with(self.shared.window, |w| {
                let before = w.prompts.len();
                w.prompts.retain(|p| !matches!(p.reply, Reply::Prompt { prompt_id: id, .. } if id == prompt_id));
                before != w.prompts.len()
            });
            if removed {
                notify(&self.shared);
            }
        }
    }
}

impl TabPermissions {
    /// Answer from an earlier decision, or queue the request for the user.
    fn ask(&self, origin: String, kinds: Vec<Kind>, reply: Reply) {
        let decided = with(self.shared.window, |w| {
            match w.decisions.lookup(&origin, &kinds) {
                Some(allow) => Some((allow, reply)),
                None => {
                    w.next_id += 1;
                    let id = w.next_id;
                    w.prompts.push(Pending {
                        id,
                        tab: self.tab,
                        origin,
                        kinds,
                        reply,
                    });
                    None
                }
            }
        });
        match decided {
            Some((allow, reply)) => reply.answer(allow),
            None => notify(&self.shared),
        }
    }
}
