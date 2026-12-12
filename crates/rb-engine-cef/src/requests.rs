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
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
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
    /// Cancel handles of downloads in progress.
    cancels: HashMap<u32, DownloadItemCallback>,
    prompts: Vec<Pending>,
    decisions: Decisions,
    next_id: u64,
}

thread_local! {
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

pub fn cancel_download(window: WindowKey, id: u32) {
    if let Some(callback) = with(window, |w| w.cancels.get(&id).cloned()) {
        callback.cancel();
    }
}

pub fn clear_downloads(window: WindowKey) {
    with(window, |w| w.downloads.clear_finished());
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
            let path = with(window, |w| w.downloads.reserve(&dir, &suggested));
            let total = item.total_bytes();
            with(window, |w| {
                w.downloads.update(Download {
                    id: item.id(),
                    path: path.clone(),
                    received: 0,
                    total: (total > 0).then_some(total),
                    state: DownloadState::InProgress,
                })
            });
            debug!(tab = %self.tab, id = item.id(), "download starting");
            callback.cont(Some(&CefString::from(path.to_string_lossy().as_ref())), 0);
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
            let changed = with_open(self.shared.window, |w| {
                // Updates before `on_before_download` have no path yet.
                let Some(path) = w.downloads.path_of(id).map(PathBuf::from) else {
                    return false;
                };
                match (state, callback) {
                    (DownloadState::InProgress, Some(cb)) => {
                        w.cancels.insert(id, cb.clone());
                    }
                    (DownloadState::InProgress, None) => {}
                    _ => {
                        w.cancels.remove(&id);
                    }
                }
                w.downloads.update(Download {
                    id,
                    path,
                    received,
                    total: (total > 0).then_some(total),
                    state,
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
