# Code-quality and performance pass

**Date:** 2026-12-12 · **Machine:** shared cloud VM, 4 vCPU Xeon @ 2.1 GHz, Linux 6.18, no GPU (Xvfb) · **Benchmarks:** `cargo bench -p rb-tabs -p rb-lifecycle -p rb-session -p rb-metrics`

## Question
Before new features (history, bookmarks), where does Ferro's own code spend time and memory? What can be removed or shared without changing behaviour?

The method had four steps:
1. Measure.
2. Review every crate and the shell for repeated logic (DRY), unused code (YAGNI) and slow data structures.
3. Fix only what measurement or the review justified.
4. Measure again.

## Method
- **Micro-benchmarks** (criterion, new in this pass) cover the pure hot paths at 50 tabs (a typical window) and 500 tabs (a heavy session):
  - tab model operations (`rb-tabs/benches/store.rs`);
  - the lifecycle planner (`rb-lifecycle/benches/plan.rs`);
  - session capture and restore (`rb-session/benches/session.rs`);
  - memory sampling of the process tree (`rb-metrics/benches/sample.rs`).

  The "before" numbers were saved as a criterion baseline (`--save-baseline before`) and compared with `--baseline before`.
- **End to end:** the debug build before and after the pass ran the same test: 20 tabs from the local corpus, 30 s to settle, then `bench/compare/monitor.py` for 60 s. Each build ran twice, alternating.

**Noise.** The VM is shared. Code this pass did not touch moved by up to ±30% between runs (`activate`, `open_close`). Only changes well beyond that are claimed below.

## Results

### Micro-benchmarks (median)

| Operation | Tabs | Before | After | Change |
|---|---|---|---|---|
| Drag a tab into a group | 50 | 6.1 µs | 2.5 µs | −59% |
| Drag a tab into a group | 500 | 1.12 ms | 62 µs | **−94%** |
| Add a tab to a group | 500 | 0.93 ms | 71 µs | **−92%** |
| Keyboard move (Ctrl+Shift+↑), 10 steps | 500 | 11.3 ms | 0.80 ms | **−93%** |
| Restore a session (groups, two workspaces) | 50 | 34 µs | 19 µs | −45% |
| Restore a session (groups, two workspaces) | 500 | 25.4 ms | 2.5 ms | **−90%** |
| Lifecycle plan, critical pressure | 500 | 75 µs | 49 µs | −27% (noise level) |
| Lifecycle plan, idle | 500 | 16.6 µs | 17.2 µs | unchanged |
| Session capture + JSON, every tick | 500 | 96 µs | 104 µs | unchanged (noise) |
| Memory sample of the process tree (91 processes) | — | 389 µs | 391 µs | unchanged |

The scaling problem is fixed. Before, a drag at 500 tabs cost 180× more than at 50 tabs (O(n·groups) for each call). Now it costs 25× more, roughly linear in the tab count. Restoring 500 tabs was quadratic: each grouped tab re-sorted the whole workspace.

### End to end: 20 tabs, idle (60 s, median PSS, mean CPU of one core)

| Run | Total PSS | Browser process PSS | Browser process CPU | All processes CPU |
|---|---|---|---|---|
| Before, run 1 | 355 MiB | 136 MiB | 0.52% | 0.80% |
| After, run 1 | 363 MiB | 138 MiB | 0.50% | 0.88% |
| Before, run 2 | 361 MiB | 139 MiB | 0.53% | 0.82% |
| After, run 2 | 363 MiB | 139 MiB | 0.49% | 0.81% |

There is no measurable difference while idle, and none was expected. The fixed hot paths run on user actions (drag, group, move, restore), not on the 1 s tick. Ferro's own per-tick work is about 0.1 ms at 500 tabs (session capture plus UI state) and about 0.4 ms every 5 s (memory sample). That is under 0.02% of a core, far below Chromium's own idle cost. So the tick was left as it is (see "Measured and kept").

## What changed

### Data structures and algorithms
- **`TabStore::normalize` used to be O(n·g)**: n tabs, g groups. For each group it scanned the whole order, and it tracked the groups it had already placed in a `Vec`. Every drag, regroup, keyboard move and grouped restore runs it.
  - Now it is one stable sort keyed by (unpinned, position of the group's first tab), with a `HashMap` of group to first position: O(n log n).
  - A property test checks it against the old algorithm, kept in the tests as the specification, on random layouts and orders.
- **`TabStore::set_group`** no longer clones the workspace order to find its anchor.
- **Lifecycle planner**: the memory already freed by idle discards is now summed from those tabs directly. Before, each one was looked up again with a linear `find` (O(n·d)).
- **Downloads page**: the page used to rebuild its whole list every second while open. That meant up to 2,000 entries, a file-system check for each finished file, and a JSON serialization, just to compare against the previous string. Now `DownloadStore` keeps a revision counter, and the page rebuilds only when the history or the "ask where" setting changes, or when it opens. In a live check, progress, pause and resume still updated on screen.
- The engine's download list was cloned twice per tick (once to sync, once for the sidebar). It is now cloned once per refresh.

### Don't repeat yourself
- **One URL parser for hosts.** There were four hand-written ones: shields (`rb-privacy`), permissions (`origin_host`), the sidebar and command bar (`ui::host_of`), and the downloads site label (`site_of`). Each handled different edge cases.
  - Two were wrong. Shields could not match an IPv6 page (`[::1]:8080` gave `[`). "Forget permissions" keyed a URL with user info or a `:` in the query differently from the permission's origin.
  - They are replaced by `rb_core::url::{is_web, authority, host}`, with tests. `can_fetch_again` was the same as `is_web`.
- **Shell commands:**
  - The UI and command-bar handlers mapped every error to a `String` about 30 times. One `CmdResult` (`Box<dyn Error>`) now lets each arm use `?`.
  - "Open a tab and show it" was written out four times; it is now `open_tab`.
  - "The active tab if loaded" was written out three times; it is now `loaded_active`.
  - Back and forward were handled in three places; they now go through `go`.
  - "Remove a download from history and engine" was written out twice; it is now `forget_download`.
  - The UI's buttons and the command bar called the full shortcut handler, which refreshed the UI, and then refreshed again themselves. Both now call `shortcut()`, which does not refresh.
- **Overlays:** the command bar and the downloads page each had a copy of the create, attach, show, hide and run-script code. Both now use one `OverlayPage`. Four copies of "run script in a UI view" are now `run_js`.

### You aren't gonna need it
These were removed:
- `Browser::policy_mut`, `CefEngine::view_count`, `CefEngine::download_path`, `requests::download_path`, `DownloadList::path_of` and `MockEngine::view_bytes`. None had a caller.
- `rb-privacy`'s `Counters`. These were two atomic increments on CEF's IO thread for every network request, and nothing read them; the per-tab blocked count lives in the engine.
- `Decision::Redirect`. No redirect resources are loaded, so `adblock` never returns one, and the engine treated it as a block anyway.
- serde derives (and the serde dependency) on `rb-core`, `rb-tabs` and `rb-lifecycle`. Nothing serializes these types; the session has its own file types. Deserializing a `TabStore` would also have been a bug: its id generator was skipped, so new tabs would reuse ids.
- The `as_address` wrapper in the command bar.

**Net:**
- Existing files: 141 fewer lines (+582 / −723 across 22 files, tests included).
- New: `rb_core::url` (46 lines with its tests) and the four benchmarks (265 lines).
- `shell.rs` went from 2,572 to 2,454 lines.

### Fixed along the way
On a window resize, the downloads page used to follow only at the next 1 s tick, and the command bar not until it reopened. Both now move with the layout event that already moved the corner masks (`place_overlays`). Checked live with a resize while the downloads page was open.

## Measured and kept
- **Session save check every tick.** Capturing the session and serializing it to compare costs 0.1 ms at 500 tabs, once a second. A revision counter on `TabStore` would skip it, but every `&mut` path would have to bump the counter. That is more risk than 0.01% of a core is worth.
- **Memory sampling** reads `/proc/*/stat` for every process on the system to find the browser's children: 0.4 ms every 5 s. `/proc/<pid>/task/*/children` would be cheaper but is not available on every kernel, and a fallback means two code paths. Kept.
- **Command bar search** scores every tab on each keystroke. At 500 tabs this is well under a frame, so it was only tidied.
- **`TabStore` maps** stay `BTreeMap`. Ordered iteration is what the session and the sidebar want, and lookups at these sizes cost nanoseconds.
- **Per-site shields** (`set_shields`) and **filter list hot-swap** (`replace_engine`) have no UI yet. They are kept because they are the designed path for the Brave-like shields toggle and for list updates (spike S3), and both have tests.

## Checks
- `cargo fmt --check`, and `cargo clippy --workspace --all-targets -D warnings`, including the CEF crates. Also clippy for macOS and Windows targets with `ferro/dox`.
- `cargo test --workspace`: 129 passed. The new tests are the `normalize` property test and the URL tests; two host-parser tests moved into `rb-core`.
- UI tests: sidebar 46, toolbar 25, downloads 27 and snapshot 13, all passed.
- Live smoke tests (Xvfb):
  - new tab;
  - the downloads page opened from the shortcut, then the window resized;
  - "Pin tab" and "New workspace" from the command bar;
  - switching workspace by shortcut, then back;
  - a slow download with the page open: progress updated, then pause and resume;
  - quitting with the download running, and "Close and cancel".
