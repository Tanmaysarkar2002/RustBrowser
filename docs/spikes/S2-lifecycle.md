# Spike S2: lifecycle primitives on CEF

**Status:** freeze, resume and discard measured on CEF 158 (Linux). The isolated-world form capture still needs a run.

**Question (study §11):** do freeze, purge and close/recreate work through CEF, and how much memory do they actually reclaim per page?

## How it was measured

- `ferro --scenario=s2 --urls=<base>,<page>,…` drives the real shell (`apps/ferro/src/scenario.rs`).
  - The base tab stays open the whole time.
  - Each measured page goes through these steps: open → active → hidden → frozen → resumed → shown → discarded → restored → closed.
  - After each step it waits 4–10 s.
  - It then measures the total PSS of the browser's process tree (`/proc/*/smaps_rollup`) and its CPU since the previous measurement.
- `bench/corpus/serve.py` serves a local corpus of synthetic pages. Every page sends beacons for `visibilitychange`, `freeze`, `resume` and `load` (with `document.wasDiscarded`), plus a heartbeat every 2 s while it is hidden.
  - Gaps in the heartbeats show exactly when timers were stopped.
  - This makes the result independent of whether events were delivered.
- **Machine:** the 4-vCPU Linux cloud container, Xvfb, debug build, sandbox on (run as an unprivileged user). Real sites could not be loaded here (the network proxy's CA is not trusted), so these numbers are for the synthetic corpus only.

## Results

Baseline (browser, UI view and base tab): **388 MB PSS** in 10 processes. Each cell is the memory the measured page adds, in MB PSS over that baseline. CPU is for the whole process tree, as a percentage of one core.

| Page | Active | Hidden | Frozen | Resumed | Discarded | Restored | CPU hidden | CPU frozen | CPU shown after resume |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| article (light text) | +15 | +19 | +22 | +22 | +3 | +17 | 1.2% | 0.5% | 2.0% |
| dom-heavy (40k nodes) | +117 | +122 | +122 | +123 | +5 | +118 | 1.2% | 2.3% | 2.3% |
| js-heap (≈150 MB retained) | +169 | +173 | +183 | +183 | +6 | +174 | 1.0% | 15.8%¹ | 32.1% |
| js-garbage (garbage-heavy) | +243 | +247 | **+39** | +39 | +6 | +243 | 1.0% | 0.7% | 3.3% |
| images (decoded bitmaps) | +312 | **+198**² | +199 | +199 | +6 | +312 | 1.5% | 0.7% | 4.0% |
| busy (50 ms timer loop) | +26 | +30 | +30 | +31 | +7 | +26 | 1.2% | 0.8% | 12.9% |
| form | +21 | +25 | +27 | +27 | +12 | +22 | 1.3% | 0.5% | 1.7% |

¹ The forced GC before the freeze runs during this window.
² Chromium already drops decoded images from hidden tabs; we get this without doing anything.

Every measured page received exactly one `freeze` and one `resume` event. Heartbeats stopped at the freeze and started again at the resume.

## Findings

1. **Freezing saves CPU, not memory.**
   - A frozen tab keeps 97–104% of its hidden-state PSS.
   - The exception is a page holding collectable garbage, where the GC before the freeze recovered 85% (247 → 39 MB).
   - Freezing still matters: it stops timers and background work completely, which is what saves battery. But it is not the memory lever.
2. **Discarding is the memory lever.**
   - Close + recreate frees 95–99% of a page's cost. What remains (3–12 MB) is mostly measurement noise plus the shared renderer.
   - Restoring costs a full reload, and the restored size matches the first load.
3. **`Memory.forciblyPurgeJavaScriptMemory` must not be used.**
   - It simulates an out-of-memory intervention. The page never runs again: no `resume` event, and timers stay dead even after `Page.setWebLifecycleState: active` and after the tab is made visible.
   - A busy page that used 12% CPU before stayed at 1.3% when shown.
   - The study (§6.1) proposed this command. It is replaced by `HeapProfiler.collectGarbage`, sent before the freeze while the page can still run.
4. **`Page.setWebLifecycleState` works as specified** once the purge is gone. Both directions return `{}`, deliver the page events, and work on a hidden page. CDP results are now logged through a `DevToolsMessageObserver`, because a failed command used to be invisible.
5. **Our discard is invisible to the page.** After restore, `document.wasDiscarded` is `false`, because to Chromium this is a fresh load. Form contents are lost (`form.html` came back empty). So the zero-state-loss promise depends entirely on our own snapshot and restore. **This is now the critical path for memory savings.**
6. **Hidden tabs are already throttled by Chromium.** Their timers fire about once per second (Chromium's background timer throttling). The busy page uses about 7% of a core while visible and about 1.2% while hidden; freezing takes it to about 0.8%. The extra saving comes from freezing many tabs, and on battery.

7. **CEF's `AudioHandler` cannot detect audible tabs.** It is a capture API: CEF mutes the browser's own output while capturing, and our handler never accepted a capture, so it never fired. Found on a real site (tanmaysarkar.dev, which has an engine sound): Ferro froze a tab that was playing audio.
   - Replaced by the CDP `WebAudio` and `Media` domains, enabled per tab: a running Web Audio context or a playing media element marks the tab audible.
   - The media log has no clean play/pause pair. Playback shows as `kPipelineStateChange → kPlaying`, and a looping track sends `kEnded` then `kPlaying` on every loop. Once a tab is hidden, those can arrive in separate batches.
   - So a tab stays audible for 15 s after its sound stops, like Chromium's "recently audible" state (`crates/rb-engine-cef/src/audio.rs`, unit-tested).
   - **Verified:** a Web Audio page, an `<audio>` loop and the real site all stayed awake through "Sleep other tabs". A stopped tab became freezable after the grace period.

## What changed because of S2

- `Command::Freeze` now runs GC, then freezes. The purge has been removed (`crates/rb-engine-cef`).
- `MockEngine` now assumes a frozen tab keeps 95% of its memory (was 85%). The simulator's "freeze only" policy now saves 5% instead of 14%. The default policy still ends near 1.4 GB, because the savings come from discards.
- ADR 0004 is accepted, with the rationale corrected: freezing is the CPU/battery tier, and discarding is the memory tier.
- **Shell fixes found while running S2:**
  - The `RefCell` re-entrancy in `can_close` panicked across FFI and aborted the process. Fixed: the shell now closes the window only after the borrow ends.
  - A tab's browser closing used to forward the close to the window.
  - The window could not close at all, because Views-hosted browsers are only destroyed with their view or window. Fixed: during shutdown, `do_close` lets CEF close the window.

## Privacy note (also from these runs)

The proxy log and a Chromium net-log showed background requests the user never asked for:
- `dl.google.com` (component updater);
- `clients2.google.com/time` (network time);
- `www.google.com/async/folae` (omnibox AI-mode eligibility);
- `redirector.gvt1.com` (spellcheck dictionary);
- a preconnect to `www.google.com`.

The shell now passes `disable-background-networking`, `disable-component-update`, `disable-domain-reliability`, `disable-breakpad`, `metrics-recording-only`, `no-pings`, and `disable-features=NetworkTimeServiceQuerying,AimEnabled,AimServerEligibility…`. That removed the first three. The last two were fixed later (net-log, Ferro on CEF 158; checked with DevTools open too):
- **`www.google.com` preconnect:** Chromium preconnects to the default search engine every few seconds (`is_preconnect: true`, no request behind it). Fixed by adding the `PreconnectToSearch` feature to the disabled list.
- **Spellcheck dictionary download:** neither the `disable-spell-checking` switch nor CEF's runtime `set_preference` worked (it refused every preference we tried, even `intl.accept_languages`). Ferro now writes `spellcheck.dictionaries = []`, `browser.enable_spellchecking = false` and `net.network_prediction_options = 2` (no preconnect or prefetch guesses) into the profile's `Preferences` file before Chromium starts (`apps/ferro/src/profile_prefs.rs`). Spellcheck stays off until Ferro ships dictionaries itself.
- **Found on the way:** CEF passes its own `--disable-features` list, and Chromium reads only the last one, so ours had been cancelling CEF's (`LensOverlay` and others). The shell now merges the two lists.

After these, a net-log of a full run shows connections only to the sites opened.

## Form snapshots (after S2)

Finding 5 is addressed by [ADR 0005](../adr/0005-page-snapshots.md). Before discarding, Ferro takes a snapshot of edited fields and the scroll position over CDP, and puts them back when the tab is restored.

**Verified in Ferro:**
- Text typed into `form.html` (an input and a textarea) survived a planner discard: freeze, then discard, then reopen.
- `Runtime.evaluate` still answers on a frozen page.
- The sidebar marks a sleeping tab whose edits are saved.
- The typed text never appeared in the debug log.

## Still to do in S2

- Run the form snapshot in an isolated world (ADR 0005, alternatives).
- The same table for real sites. This needs a machine with normal network access (the user's).
- Release-build numbers, and a longer hidden period (Chromium's intensive throttling starts after 5 min).
