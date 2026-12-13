//! The Ferro browser shell. See `main.rs` for usage.
//!
//! On Linux, the `ferro` binary calls [`run`]. On Windows the sandbox needs
//! CEF's own host process: `bootstrap.exe`, shipped as `ferro.exe`, sets up
//! the sandbox and then calls `RunWinMain` in this library, built as
//! `ferro.dll`, handing over the sandbox information that CEF needs in every
//! process. Ferro never starts without it (study §8.8).

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod brand;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod corners;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod downloads;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod filter_lists;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod library;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod palette;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod profile_prefs;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod scenario;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod settings;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod shell;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod ui;

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use shell::run;

/// Entry point called by CEF's `bootstrap.exe` (`ferro.exe`), for this and
/// every subprocess. Declared in CEF's `include/cef_sandbox_win.h`.
///
/// `sandbox_info` is created and owned by the host; it is only passed on to
/// CEF. The other arguments are not needed: CEF reads the instance and the
/// command line itself.
#[cfg(target_os = "windows")]
// Exporting an unmangled symbol is `unsafe` in edition 2024: it is the one
// name CEF's host looks up, with the signature from CEF's header.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn RunWinMain(
    _instance: *mut std::ffi::c_void,
    _command_line: *const u16,
    _show: i32,
    sandbox_info: *mut std::ffi::c_void,
    _version_info: *mut std::ffi::c_void,
) -> i32 {
    run(sandbox_info)
}

/// As [`RunWinMain`], for CEF's console host `bootstrapc.exe`, which keeps a
/// console for logs (development builds).
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn RunConsoleMain(
    _argc: i32,
    _argv: *mut *mut std::ffi::c_char,
    sandbox_info: *mut std::ffi::c_void,
    _version_info: *mut std::ffi::c_void,
) -> i32 {
    run(sandbox_info)
}
