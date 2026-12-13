# ADR 0013: Windows through CEF's sandbox host

**Status:** Accepted (pending a first run on Windows) · **Date:** 2026-12-13

## Context
Ferro ran on Linux only. The brief says never to compromise sandboxing for performance, and study §8.8 rules out shipping without the sandbox to get onto a platform sooner.

On Windows, the Chromium sandbox is set up in the executable's own `main`, before anything else runs. Since CEF 138, CEF provides this as a prebuilt host, `bootstrap.exe`, or `bootstrapc.exe` for a console:
- the host sets up the sandbox;
- it loads a DLL named after the executable;
- it calls the DLL's exported `RunWinMain` (or `RunConsoleMain`), passing the sandbox information that every CEF process needs.

Linking CEF's sandbox library into a Rust executable is no longer supported.

Ferro's shell also had Linux-only parts:
- process memory and memory pressure (read from `/proc`);
- the profile location (XDG).

## Decision
- **Ferro becomes a library.** The modules move from `main.rs` to `lib.rs`. `ferro::run(sandbox_info)` returns the exit code.
  - On Linux, the `ferro` binary calls it with no sandbox information; Chromium's zygote sets up the sandbox there.
  - On Windows, `lib.rs` exports `RunWinMain` and `RunConsoleMain` with the signatures from CEF's `include/cef_sandbox_win.h`. Both call `run`, which passes the host's sandbox information to `execute_process` and `initialize`.
- **One allowed unsafe item in the shell.** `#[unsafe(no_mangle)]` on these two functions is Ferro's only `unsafe` item. It is allowed for them alone, under the workspace's `unsafe_code = "deny"`.
- **The bundle.** `scripts/bundle-windows.ps1` builds the DLL with `cargo rustc --crate-type cdylib`, so Linux builds do not link a shared library they never use. It then assembles `dist\ferro-windows`:
  - `ferro.dll`;
  - CEF's runtime files;
  - `bootstrapc.exe` (debug) or `bootstrap.exe` (release), renamed `ferro.exe`.
- **CEF's minimal distribution.** Its hosts are unsigned. A signed host would only load a DLL signed with the same certificate, which becomes a release-signing task.
- **The static C runtime on Windows** (`.cargo/config.toml`, `+crt-static`). This matches CEF's C++ wrapper, which `cef-dll-sys` builds with `/MT`.
- **Memory on Windows** (`rb-metrics`, a small audited `unsafe` module, as ADR 0002 allows):
  - **Process tree.** The tree comes from a ToolHelp snapshot. Each process is taken once, because reused process ids can make parent links circular.
  - **Per-process memory.** The private bytes of each process (`PrivateUsage`, what Chrome's task manager calls the memory footprint) stand in for Linux's PSS. They can be summed over the tree without counting shared pages twice.
  - **CPU time** comes from `GetProcessTimes`.
  - **Pressure** comes from available physical memory, with the thresholds of Chromium's own Windows memory-pressure monitor:
    - on machines over 3.5 GB, moderate below 1,000 MB and critical below 400 MB;
    - on smaller machines, 500 MB and 200 MB.
- **Profile** in `%LOCALAPPDATA%\Ferro\User Data`. It is local, not roaming, as with Chrome.
- **Already portable:**
  - the key in Credential Manager (`keyring`);
  - downloads in `%USERPROFILE%\Downloads`, with the `Zone.Identifier` mark (ADR 0011) and "Show in folder" through `explorer /select,`;
  - shortcuts, from CEF's Windows key codes.

## Alternatives considered
- **Run without the sandbox (`no_sandbox`) on Windows for now.** This is the shortest path, and the one the brief forbids.
- **Link `cef_sandbox.lib` into a Rust `main`.** CEF no longer supports this since the bootstrap host replaced it. The library is built with a specific MSVC toolchain and would tie Ferro to it.
- **Ferro's own launcher executable instead of CEF's bootstrap.** It would add a custom icon and version information. It would also mean re-implementing the sandbox setup that CEF ships and tests. Instead, the bundle script brands the host with `ferro-brand` (`apps/ferro-brand`). It replaces the host's icons with Ferro's and its version strings with Ferro's name, so Explorer, the taskbar and Task Manager show Ferro. It edits only resources: the code sections stay byte-identical (checked against CEF 158's `bootstrap.exe` and `bootstrapc.exe`), and so does the sandbox setup.
- **`cdylib` in `Cargo.toml`.** Simpler to build, but every Linux build would also link an unused 110 MB shared library.

## Consequences
- **Checked so far, without a Windows machine:**
  - the workspace, the shell and the engine type-check and pass clippy for `x86_64-pc-windows-msvc`;
  - the Windows sampling module's pure parts (the tree walk and the pressure thresholds) are unit-tested on Linux;
  - the bundle script parses, and assembles the expected layout in a dry run.
- **Not yet checked.** Running the Windows sampling tests under Wine failed: Wine crashes in this container even on a hello-world program. They run on Windows with `cargo test -p rb-metrics`.
- **The first run on Windows** follows the checklist in `docs/windows.md`. The sandbox check there is the integrity level of the renderer processes.
- **macOS** still needs its helper app bundles and the sandbox library. It is the next port.
- **The downloads folder** is the default one under the user's folder. A Downloads folder moved elsewhere (Known Folders) is not followed yet.
