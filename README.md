# Ferro

A memory-efficient, privacy-first, developer-friendly desktop browser. It uses Chromium's engine through CEF, and a **Rust core** owns the browser layer: the tab lifecycle and memory policy, privacy filtering, sessions, process supervision, and DevTools integration.

> **Status: Phase 1 spikes.** The Rust core builds and is tested. The CEF shell runs on Linux (sandboxed). The Windows port (sandboxed, through CEF's sandbox host) builds and runs; its full test checklist is still open: see [docs/windows.md](docs/windows.md) and [ADR 0013](docs/adr/0013-windows-sandbox-host.md). It has:
>
> - a live tab sidebar with pinned tabs and a right-click menu (pin, never sleep, close);
> - a menu on the logo at the top of the sidebar (click or right-click it) for everything else (new tab, private window, reopening a closed tab, history, bookmarks, downloads, find in page, print, DevTools, settings), with each command's shortcut shown beside it;
> - a Settings page (Ctrl+, or the logo's menu): search engine, when background tabs go to sleep, asking where to save downloads, ad blocking, and clearing history, download history, cookies and the cache. Settings are preferences, not browsing data, so `settings.json` is plain JSON;
> - its own logo, Fe (Ferro is Italian for iron), on its windows and, on Windows, on `ferro.exe` ([`apps/ferro/assets`](apps/ferro/assets));
> - workspaces and colour-coded, collapsible tab groups, with drag and drop ([ADR 0007](docs/adr/0007-groups-and-workspaces.md));
> - session restore: tabs, pins and workspaces come back after a restart or crash, loading lazily ([ADR 0006](docs/adr/0006-session-file.md));
> - a new-tab page: a search box (with the engine chosen in Settings), the sites you visit most and your newest bookmarks. It is one of Ferro's own pages laid over the blank tab, so it makes no network request and your history never reaches web content. A private window shows no history there;
> - site icons in the sidebar, the command bar, the new-tab page and the history, kept encrypted like the history and cleared with it (a coloured letter where a site has none);
> - find in page (Ctrl+F; Enter, F3 or Ctrl+G for the next match, with Shift for the previous), page zoom (Ctrl+=, Ctrl+-, Ctrl+0; the toolbar shows the level and resets it on a click), reopening closed tabs with their back/forward history (Ctrl+Shift+T, the last 20 per window, in memory only) and printing (Ctrl+P). Zoom is kept per site while Ferro runs; Chromium would save it in plaintext with the sites' names, so Ferro removes it from the profile at start and at quit;
> - a URL bar, and a Ctrl+K command bar that searches open tabs, bookmarks and history, opens addresses and runs commands;
> - browsing history (Ctrl+H) and bookmarks (Ctrl+D, Ctrl+Shift+O), saved encrypted. Chromium's own plaintext history files are turned off and deleted ([ADR 0012](docs/adr/0012-history-and-bookmarks.md));
> - Chromium DevTools (F12), in a window of its own. CEF 158 only makes Chrome-style DevTools, which cannot be docked in Ferro's window safely: closing a docked one crashed the browser on the next window switch and kept memory;
> - ad and tracker blocking, on by default and switchable in Settings. Ferro fetches EasyList and EasyPrivacy anonymously from `raw.githubusercontent.com` into the profile's `filter-lists` folder, refreshes them every four days, and waits for the saved rules before restoring tabs, so no page loads unblocked. `--filter-lists` replaces the fetched lists (tests, benchmarks);
> - downloads with safe, never-overwriting names, a downloads page (Ctrl+J) with search, pause, resume and retry, and an encrypted download history; camera, microphone and location prompts in the toolbar ([ADR 0011](docs/adr/0011-downloads-and-permissions.md));
> - private windows (Ctrl+Shift+N): each has its own in-memory profile, and nothing in it is saved ([ADR 0010](docs/adr/0010-private-windows.md));
> - tab freezing and discarding, where a discarded tab keeps its form fields, rich-text editors, scroll position ([ADR 0005](docs/adr/0005-page-snapshots.md)) and back/forward history ([ADR 0008](docs/adr/0008-saved-history.md)). These survive a restart, encrypted with a key kept in the OS keychain ([ADR 0009](docs/adr/0009-encrypted-page-state.md)).
>
> Measured against Chrome 158 on the same session, median of 3 runs each: 906 MB vs 1,205 MB with 7 tabs open, and 456 MB vs 1,045 MB after discarding the background tabs. Rich-text editors survive Ferro's discard and not Chrome's ([benchmark](docs/benchmarks/ferro-vs-chrome.md)).
>
> macOS packaging is next, after the first Windows run. See [S1](docs/spikes/S1-cef-shell.md) and [S2](docs/spikes/S2-lifecycle.md).

## Install

Download the latest version from [Releases](https://github.com/Tanmaysarkar2002/RustBrowser/releases):

- **Windows 10 or 11 (64-bit):** run `ferro-…-windows-x64-setup.exe`. The installer isn't signed yet, so SmartScreen may warn you: choose **More info**, then **Run anyway**. Ferro is on its way to winget too: once Microsoft accepts it, `winget install Ferro` installs it with no warning ([docs/winget.md](docs/winget.md)).
- **Ubuntu, Debian and their relatives (64-bit):** `sudo apt install ./ferro_…_amd64.deb`, then start Ferro from your applications or run `ferro`.
- **Other Linux distributions:** extract `ferro-…-linux-x64.tar.gz` and follow `INSTALL.txt` inside.

**Known limits:** no extensions, sync or macOS version yet; Ferro can't be made the default browser yet; updates aren't automatic. History and bookmarks are saved only with a system keychain (Credential Manager, GNOME Keyring or KWallet); without one they last until Ferro closes.

Found something wrong, or have an idea? [Open an issue](https://github.com/Tanmaysarkar2002/RustBrowser/issues/new/choose).

Releases are built by the [Release workflow](.github/workflows/release.yml): it builds both systems, installs each package on a clean machine, runs a scripted session (open, freeze, discard, restore, quit), and drafts the release. Packaging: [`scripts/package-linux.sh`](scripts/package-linux.sh), [`packaging/windows/ferro.iss`](packaging/windows/ferro.iss). Publishing a release starts the [winget workflow](.github/workflows/winget.yml), which offers it to Windows' package manager.

## UI concept

An original design in the spirit of Dia's calm, sidebar-first browsing, built around our own features (tab sleep states, memory meter, shields): [interactive canvas](https://claude.ai/artifact/Efs3ybqNJgMjTFQFCiuWRW) · sources in [`design/ui-concept/`](design/ui-concept/README.md).

## Workspace

| Crate | What it does | Needs CEF? |
|---|---|---|
| `rb-core` | IDs, `Millis` (testable time), `TabState`, `Pressure` | no |
| `rb-lifecycle` | Tab state machine + pure freeze/discard **planner** with property-tested safety rules | no |
| `rb-tabs` | Tabs, groups, workspaces | no |
| `rb-session` | Session save and restore; encrypted stores for browsing history, bookmarks and downloads; search and ranking | no |
| `rb-engine` | Engine-neutral `Engine` trait (commands in, events out) + a mock engine | no |
| `rb-browser` | Coordinator: tab model + planner + engine, crash recovery | no |
| `rb-privacy` | Ad/tracker blocking on Brave's `adblock` engine, hot-swappable lists, per-site shields | no |
| `rb-metrics` | Process-tree memory (Linux PSS, Windows private bytes) and memory pressure (Linux PSI, Windows available memory) | no |
| `rb-sim` | Lifecycle simulator: compares policies over a scripted 50-tab session | no |
| `rb-engine-cef` | `Engine` on CEF 158; network blocking hook; CDP freeze | **yes** |
| `apps/ferro` | Spike S1 shell (Linux for now) | **yes** |

## Build and test

Plain `cargo` commands skip the CEF crates, so they work without Chromium binaries:

```sh
cargo test                                   # core crates
cargo run -p rb-sim --release                # policy simulator (synthetic memory model)
./scripts/fetch-filter-lists.sh              # EasyList + EasyPrivacy into ./filter-lists
RB_FILTER_LISTS=filter-lists/easylist.txt:filter-lists/easyprivacy.txt cargo bench -p rb-privacy
cargo bench -p rb-tabs -p rb-lifecycle -p rb-session -p rb-metrics   # hot paths (docs/benchmarks/code-quality-pass.md)
```

Type-check the CEF crates without downloading CEF:

```sh
cargo clippy --workspace --all-targets --features rb-engine-cef/dox,ferro/dox
```

Run the shell (Linux, CEF downloaded by the build or via `CEF_PATH`):

```sh
cargo run -p ferro -- --urls=https://example.com,https://en.wikipedia.org
```

Ad blocking fetches its lists on the first run. To use fixed lists instead (as the benchmarks do), add `--filter-lists=filter-lists/easylist.txt:filter-lists/easyprivacy.txt`.

## Documents

- [Phase 1 feasibility study](docs/01-feasibility-study.md)
- [Architecture Decision Records](docs/adr/README.md)
- Spikes: [S1 CEF shell](docs/spikes/S1-cef-shell.md) · [S2 lifecycle memory](docs/spikes/S2-lifecycle.md) · [S3 privacy hook](docs/spikes/S3-privacy-hook.md)

Reference browsers (Dia, Firefox, Brave, Chrome) are behavioural references only. No code, names or branding are copied.

## License

Ferro is licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Unless you state otherwise, any contribution you submit for inclusion in Ferro is licensed the same way, without any additional terms. Chromium and CEF keep their own licences, which ship with every download (`CREDITS-chromium.html`).
