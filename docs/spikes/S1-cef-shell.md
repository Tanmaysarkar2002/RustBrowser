# Spike S1 — CEF + Rust shell

**Status:** runs on Linux (Xvfb, debug build, sandbox on). Questions 1, 3, 5 and 6 are answered below; 2 and 4 are still open.

## What exists

- `crates/rb-engine-cef`: `rb_engine::Engine` on CEF (`cef` crate 158.1.0, CEF 158). One `Client` per tab, so every callback knows its `TabId`. It handles title/URL changes, audio start/stop (an exemption signal), renderer termination (crash recovery), keyboard shortcuts, and network blocking in `OnBeforeResourceLoad` through `rb-privacy`. Freezing goes over CEF's in-process CDP channel (`HeapProfiler.collectGarbage`, then `Page.setWebLifecycleState`; the purge was dropped after S2), and every CDP result is logged.
- `apps/ferro`: one CEF Views window with a 260 px UI view (a static page for now), a fill-layout content panel holding the tab views, a 1 s tick (engine events) and a 30 s lifecycle/memory tick (PSS of the process tree, Linux PSI pressure). It is driven by command-line URLs and keyboard shortcuts until the UI bridge exists; live state shows in the window title.
- No `unsafe` in our code. The `cef` crate wraps the C API.

## Verified

- `cargo check` / `clippy` with `--features dox` pass on Linux, macOS and Windows targets, against the real 158 bindings.
- The pure parts (shortcut mapping, data-URL encoding) have passing unit tests.

## Answers from running it (2026-12-11)

1. **Tab switching works.** One visible `BrowserView` in the fill-layout panel, the rest hidden. Hiding a view does fire `visibilitychange` → `hidden` in the page.
3. **Freeze and resume work on hidden views.** `freeze`/`resume` are delivered and timers stop and restart. The purge broke resume; see [S2](S2-lifecycle.md).
5. **Shutdown now works**, after three bugs found by running it:
   - a panicking `RefCell` borrow in `can_close` that aborted the process;
   - tab closes being forwarded to the window;
   - a window that never closed, because Views-hosted browsers only die with their window.
   The shell now retries `Window::close` from its tick until every browser's `try_close_browser` reports ready. During shutdown, `do_close` returns 0.
6. **The Linux sandbox starts** with unprivileged user namespaces, running as a non-root user. Chromium refuses to run as root with the sandbox on, and we do not turn it off.

Also found:
- CEF needs an `$ORIGIN` rpath (`apps/ferro/build.rs`) to find `libcef.so`.
- Without extra switches CEF phones home (see the privacy note in S2).

## DevTools (2026-12-11)

Chrome's own DevTools, in a window of its own, one per tab. Open and close it with F12, Ctrl+Shift+I or the toolbar button. (It was docked on the right of the page until December 2026; see below.)

- `show_dev_tools` with Chrome runtime style: CEF 158 refuses Alloy style for DevTools popups. `on_popup_browser_view_created` puts the popup's view in a new top-level CEF window that carries Ferro's icon (`CefEngine::set_window_decorator`). Closing that window, or F12 again, closes DevTools like any browser.
- A tab with DevTools open is never frozen (`devtools_attached`).
- **Why not docked.** A Chrome-style browser takes the window it sits in for its own. Docked in Ferro's window, closing DevTools asked Ferro's window to close (which the shell had to refuse), and what was left could not be cleaned up: taking the view out of the window crashed on the next window switch (`BrowserView::FrameColorsChanged` on a null widget, Windows and Linux), and leaving it in crashed when the window closed with two or more (`~BrowserView`) and kept about 8 MB each. In its own window none of this happens, and memory returns to where it was after 10 open/close cycles.
- **Quitting with DevTools open** needs `close_dev_tools` first: the DevTools browser otherwise keeps the window alive.
- DevTools costs about 110 MB while open.

## Command bar (2026-12-11)

Ctrl+K, or the search button in the sidebar, opens a floating command bar over the page. One box does four things: switch to an open tab, open an address, search, or run a command (pin, never sleep, sleep other tabs, DevTools, reload, back and forward, new and close tab).

- **Overlay.** It is a UI `BrowserView` in a window overlay (`Window::add_overlay_view`, custom docking), placed under the toolbar. The page reports its height so the overlay fits its content. It is centred over the page view.
- **Page cards.** The page sits in a card with 10 px rounded corners and an 8 px margin, as in Dia. CEF cannot clip a browser view to a shape, but window overlays are translucent and composited above browser views. So each corner gets a 10×10 overlay that paints the window background outside a quarter circle, with anti-aliased edge pixels (`apps/ferro/src/corners.rs`). Each mask is a column of 1 px rows of plain panels: CEF panels have no absolute positioning, and a panel's background colour is reset on theme changes, including when it joins an overlay, so it is reapplied in `on_theme_changed`. The masks move when the page's bounds change. They cost no renderer and no screenshots, and stay correct while the page scrolls or plays video. Trade-off: the outer 10×10 px of each corner does not take clicks.
- **Command bar corners.** A windowed CEF view always paints an opaque rectangle: `BrowserSettings.background_color` with alpha 0 only works with off-screen rendering (tried, the corners stayed white). So when the bar opens, Ferro asks the active page for a JPEG of itself (CDP `Page.captureScreenshot`, kept in memory, never written to disk) and the bar paints the part it covers behind the card. The bar is open only briefly, so the corners being a still image goes unnoticed. With no loaded page (or if the capture fails) the corners stay white.
- **Ranking in Rust.** `apps/ferro/src/palette.rs` is pure and unit-tested. Each keystroke is a UI message, and the shell answers with `rb.results(...)`. Messages are handled synchronously, so there is no visible lag. Stale replies are dropped by echoing the query.
- **Matching.** Fuzzy matching on titles and URLs: letters in order, with bonuses for word starts, runs, prefix and substring matches. Command keywords match by prefix only.
- **Safe choices.** Choosing an entry sends its id back. The shell resolves it against the current state, so a stale entry (a closed tab, say) does nothing.
- **Shortcuts in our UI.** The UI views now have the same keyboard handler as tabs, so shortcuts work while focus is in the sidebar, toolbar or command bar. This fixes an open gap.
- **Privacy note.** The `www.google.com` connections once seen with DevTools open were Chromium's search engine preconnect, now disabled (see S2, privacy note).

## Original run instructions

```sh
cargo run -p export-cef-dir -- --force $HOME/.local/share/cef   # from the cef-rs repo, or let the build download it
export CEF_PATH=$HOME/.local/share/cef LD_LIBRARY_PATH=$CEF_PATH
./scripts/fetch-filter-lists.sh
cargo run -p ferro -- --urls=https://example.com,https://en.wikipedia.org \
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
- **Window layout:** sidebar (tabs, memory) on the left; on the right, a toolbar (back/forward/reload, address bar with security indicator and shields count; Ctrl+L focuses it) above the tab content.
  - Sidebar and toolbar are two small UI views fed the same state.
  - The second view cost about 11 MB PSS.
- **UI bridge: done (interim channel).**
  - Core → UI: on every change, the shell sends the whole sidebar state to the page as JSON (`rb.render(...)`).
  - UI → core: the page sends typed commands (`console.debug("rb-ui:" + json)`). Only the UI view's own client reads them, so web pages in tabs can't send commands.
  - Malformed or unknown commands are rejected (`apps/ferro/src/ui.rs`, unit-tested).
  - Page-supplied titles are rendered with `textContent`, and the UI page has a strict CSP.
  - Replace with a message-router IPC once the helper process runs our Rust code (needed for form capture anyway).
- Keyboard shortcuts work only while focus is in a tab, not in the sidebar.
- Redirect resources (no-op scripts) are cancelled instead of served.
- Per-tab memory attribution (renderer PID ↔ tab, spike S5).
