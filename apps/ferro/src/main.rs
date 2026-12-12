//! Ferro — spike S1 shell.
//!
//! One CEF Views window: the sidebar (tabs, pinned tabs, memory) on the left,
//! the toolbar (navigation, address bar) on top, and the tab content with
//! docked DevTools below it. The Rust core (`rb-browser`) owns the tabs, the
//! lifecycle planner runs every 30 s, and memory is sampled from the OS.
//!
//! ```text
//! ferro [--urls https://a.example,https://b.example]   restores the last session, then opens these
//!       [--session=PATH | --no-session]                session file (default: profile dir)
//!       [--no-page-state]                              keep typed text, tab, download and browsing history, and bookmarks in memory only
//!       [--filter-lists=easylist.txt:easyprivacy.txt]  shields
//!       [--freeze-after=S --discard-after=S --keep-warm=N]  planner overrides, for testing
//!       [--content-style alloy|chrome]
//! Ctrl+T new tab · Ctrl+W close · Ctrl+Tab / Ctrl+Shift+Tab switch · Ctrl+L address bar
//! Ctrl+R reload · Ctrl+Shift+S sleep (freeze) all other tabs · F12 DevTools
//! Ctrl+K command bar: switch tabs, open an address, search, run a command
//! Ctrl+Shift+N private window: in-memory profile, nothing saved
//! Ctrl+J downloads page: search, pause, resume, retry; the history is saved encrypted
//! Ctrl+H history · Ctrl+Shift+O bookmarks · Ctrl+D bookmark this page (saved encrypted)
//! Permission requests (camera, microphone, location...) are asked in the toolbar.
//! ```
//!
//! Platform status: Linux only for now. Windows needs the `bootstrap.exe`
//! sandbox host and macOS needs helper app bundles; we will not run without
//! the sandbox to get there sooner (study §8.8).

#[cfg(target_os = "linux")]
mod corners;
#[cfg(target_os = "linux")]
mod downloads;
#[cfg(target_os = "linux")]
mod library;
#[cfg(target_os = "linux")]
mod palette;
#[cfg(target_os = "linux")]
mod profile_prefs;
#[cfg(target_os = "linux")]
mod scenario;
#[cfg(target_os = "linux")]
mod shell;
#[cfg(target_os = "linux")]
mod ui;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    shell::run()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "ferro: this spike runs on Linux only so far (sandboxed Windows/macOS packaging is next)."
    );
    std::process::ExitCode::FAILURE
}
