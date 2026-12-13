//! Ferro — spike S1 shell.
//!
//! One CEF Views window: the sidebar (tabs, pinned tabs, memory) on the left,
//! the toolbar (navigation, address bar) on top, and the tab content below
//! it; DevTools (F12) opens in a window of its own. The Rust core
//! (`rb-browser`) owns the tabs, the lifecycle planner runs every 30 s, and
//! memory is sampled from the OS.
//!
//! ```text
//! ferro [--urls https://a.example,https://b.example]   restores the last session, then opens these
//!       [--session=PATH | --no-session]                session file (default: profile dir)
//!       [--no-page-state]                              keep typed text, tab, download and browsing history, and bookmarks in memory only
//!       [--filter-lists=easylist.txt:easyprivacy.txt]  block with these lists instead of the fetched ones
//!       [--freeze-after=S --discard-after=S --keep-warm=N]  planner overrides, for testing
//!       [--content-style alloy|chrome]
//! Ctrl+T new tab (search, most-visited sites, bookmarks) · Ctrl+W close · Ctrl+Tab / Ctrl+Shift+Tab switch · Ctrl+L address bar
//! Ctrl+R reload · Ctrl+Shift+S sleep (freeze) all other tabs · F12 DevTools
//! Ctrl+F find in page (Enter / F3 / Ctrl+G next, with Shift previous) · Ctrl+P print
//! Ctrl+= / Ctrl+- / Ctrl+0 zoom (per site, while Ferro runs) · Ctrl+Shift+T reopen a closed tab
//! Ctrl+K command bar: switch tabs, open an address, search, run a command
//! Ctrl+Shift+N private window: in-memory profile, nothing saved
//! Ctrl+J downloads page: search, pause, resume, retry; the history is saved encrypted
//! Ctrl+H history · Ctrl+Shift+O bookmarks · Ctrl+D bookmark this page (saved encrypted)
//! Ctrl+, settings: search engine, tab sleep timing, downloads, ad blocking, clear browsing data
//! The logo at the top of the sidebar opens a menu with all of these.
//! Permission requests (camera, microphone, location...) are asked in the toolbar.
//! ```
//!
//! Platform status: Linux, and Windows through CEF's sandbox host (see
//! `lib.rs`). macOS needs helper app bundles; we will not run without the
//! sandbox to get there sooner (study §8.8).

// On Windows the browser is `ferro.dll`, started by CEF's sandbox host (see
// `lib.rs`); this binary is the Linux entry point.
#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(u8::try_from(ferro::run(std::ptr::null_mut())).unwrap_or(1))
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "ferro: on Windows, run ferro.exe from the bundle (CEF's sandbox host, which loads ferro.dll); macOS is not supported yet."
    );
    std::process::ExitCode::FAILURE
}
