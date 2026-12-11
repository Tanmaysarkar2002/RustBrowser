# Spike S1 — CEF + Rust shell

**Status:** code written and type-checked; **not yet run.** The environment it was written in cannot reach the CEF binary CDN (`cef-builds.spotifycdn.com`).

## What exists

- `crates/rb-engine-cef`: `rb_engine::Engine` on CEF (`cef` crate 158.1.0, CEF 158). One `Client` per tab, so every callback knows its `TabId`. It handles title/URL changes, audio start/stop (an exemption signal), renderer termination (crash recovery), keyboard shortcuts, and network blocking in `OnBeforeResourceLoad` through `rb-privacy`. Freezing goes over CEF's in-process CDP channel (`Page.setWebLifecycleState`, then `Memory.forciblyPurgeJavaScriptMemory`).
- `apps/rustbrowser`: one CEF Views window with a 260 px UI view (a static page for now), a fill-layout content panel holding the tab views, a 1 s tick (engine events) and a 30 s lifecycle/memory tick (PSS of the process tree, Linux PSI pressure). It is driven by command-line URLs and keyboard shortcuts until the UI bridge exists; live state shows in the window title.
- No `unsafe` in our code. The `cef` crate wraps the C API.

## Verified

- `cargo check` / `clippy` with `--features dox` pass on Linux, macOS and Windows targets, against the real 158 bindings.
- The pure parts (shortcut mapping, data-URL encoding) have passing unit tests.

## Not verified — run these first on a machine with CEF

```sh
cargo run -p export-cef-dir -- --force $HOME/.local/share/cef   # from the cef-rs repo, or let the build download it
export CEF_PATH=$HOME/.local/share/cef LD_LIBRARY_PATH=$CEF_PATH
./scripts/fetch-filter-lists.sh
cargo run -p rustbrowser -- --urls=https://example.com,https://en.wikipedia.org \
  --filter-lists=filter-lists/easylist.txt:filter-lists/easyprivacy.txt
```

Open questions, each to be answered with evidence (screenshots, logs, numbers):

1. Window, view and layout behaviour: does the fill-layout panel with one visible `BrowserView` switch tabs cleanly, and does hiding a view tell Chromium the page is hidden (`document.visibilityState`)?
2. **Runtime style:** do Alloy-style content views work in this window, and can Chrome-style ones (`--content-style chrome`) share it? Compare DevTools and extension behaviour.
3. Does `Page.setWebLifecycleState: frozen` take effect on a hidden view (check with `document.onfreeze` and CPU usage)? Does `Resume` restore it? (Feeds S2.)
4. Shortcut capture in `OnPreKeyEvent` versus page key handlers.
5. Clean shutdown with many tabs (`can_close` / `try_close_browser` sequence).
6. Linux sandbox starts (user namespaces or SUID `chrome-sandbox`). We do not fall back to `no_sandbox`.

## Known gaps (planned)

- Windows (needs the `bootstrap.exe` sandbox host) and macOS (needs helper app bundles and NSApplication setup). The binary refuses to run there rather than run unsandboxed.
- No UI↔core IPC yet. The sidebar is static.
- Redirect resources (no-op scripts) are cancelled instead of served.
- Per-tab memory attribution (renderer PID ↔ tab, spike S5).
