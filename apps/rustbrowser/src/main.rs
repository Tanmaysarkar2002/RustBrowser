//! RustBrowser — spike S1 shell.
//!
//! One CEF Views window: a fixed-width UI view on the left, the tab content
//! panel on the right. The Rust core (`rb-browser`) owns the tabs, the
//! lifecycle planner runs every 30 s, and memory is sampled from the OS.
//!
//! Until the UI↔core IPC exists, the sidebar is static and the browser is
//! driven by keyboard shortcuts and command-line URLs:
//!
//! ```text
//! rustbrowser --urls https://a.example,https://b.example [--content-style alloy|chrome]
//! Ctrl+T new tab · Ctrl+W close · Ctrl+Tab / Ctrl+Shift+Tab switch
//! Ctrl+R reload · Ctrl+Shift+S sleep (freeze) all other tabs
//! ```
//!
//! Live state (tabs per lifecycle state, memory) is shown in the window title.
//!
//! Platform status: Linux only for now. Windows needs the `bootstrap.exe`
//! sandbox host and macOS needs helper app bundles; we will not run without
//! the sandbox to get there sooner (study §8.8).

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
        "rustbrowser: this spike runs on Linux only so far (sandboxed Windows/macOS packaging is next)."
    );
    std::process::ExitCode::FAILURE
}
