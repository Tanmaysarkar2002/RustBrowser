# Phase 1 — Technical Feasibility Study

**Status:** Draft for review · **Date:** 2026-12-11 · **Scope:** engine selection, Rust integration, UI technology, proposed architecture, risks, benchmark method, roadmap.

This document is the Phase 1 deliverable. It recommends a stack. It also lists the cheap experiments ("spikes", §11) that must confirm the recommendation before the Phase 2 architecture is frozen. Statements marked **[verify]** are believed correct but must be confirmed in a spike. They are not settled facts.

---

## 0. Executive summary

**Recommendation in one paragraph.** Build on **Chromium (Blink + V8), embedded through CEF (Chromium Embedded Framework)**. Drive it from a **Rust core** that owns everything above the engine: the tab and workspace model, tab lifecycle and memory policy, privacy filtering, sessions and profiles, process supervision, and the DevTools bridge. Use the `cef` crate (tauri-apps/cef-rs) for the binding, and confine all `unsafe` code to one crate behind an `Engine` trait. Upgrade in stages: prebuilt CEF, then CEF built from source with a small patch set, then a full Chromium fork only if a needed feature can't be reached any other way. The UI choice — web UI rendered by CEF versus a Rust-native toolkit (Slint or Iced) — is decided by a measured spike, not by preference. Servo stays a future second backend behind the same `Engine` trait.

**Why this, in brief:**

| Decision | Choice | Main reason | Main cost |
|---|---|---|---|
| Rendering engine | Chromium/Blink via CEF | Top web compatibility, Chrome DevTools come with it, CDP gives programmatic control, real Rust bindings exist | We are tied to Chromium's ~4-week security release cadence |
| Integration depth | Staged: prebuilt CEF → patched CEF → (maybe) fork | Ship an MVP in months, not years, and pay for deeper control only when a measured need shows up | Some features (fingerprint "farbling", lossless discard, MV2) need patches later |
| Gecko | Rejected for now | No supported desktop embedding API. A fork would put us inside Firefox's JS/XUL UI and Firefox DevTools, which conflicts with the "Chrome-class DevTools" requirement | We lose Gecko's memory profile (but much of it is policy we can rebuild) |
| Servo | Not for v1; designed in as a future backend | Rust-native and now embeddable (crate 0.1.0 in April 2026), but web compatibility and DevTools are not yet good enough for a daily browser | Keeping an engine abstraction adds a modest design discipline |
| System WebView / Tauri | Rejected for page content | A different engine on each OS, no control of process lifecycle, inconsistent interception and DevTools | — |
| UI | Spike decides: CEF web UI (TypeScript) vs Slint/Iced | Memory differences between them are small compared with page content, so polish, velocity and accessibility decide | One extra renderer process (web UI) or a slower path to polish (native) |
| Networking | Keep Chromium's network stack for page loads; Rust owns *policy* and the browser's own traffic | Rewriting the network stack would lose HTTP/3, HSTS, the cache, cert verification and DevTools network visibility | — |
| Memory strategy | Tiered lifecycle in Rust: throttle → **freeze** → purge → **discard**, with state snapshots | Inactive tabs are where almost all reclaimable memory lives | Lossless discard of back/forward history needs a CEF patch |

**Three assumptions this study challenges** (details in §2):

1. **Writing the shell in Rust doesn't, by itself, make the browser use less memory.** Renderer, GPU and network processes dominate a Chromium-family browser's memory. The browser-process code we write is a small fraction of it. The memory win has to come from **lifecycle policy** — deciding which tabs stay alive, frozen or discarded — and Rust is a good language for that policy. Rust's value elsewhere is correctness, safe concurrency and maintainability.
2. **"Firefox-style memory management" mostly means policy, not Gecko internals.** Firefox's allocator and garbage collector are not what make 50-tab sessions cheap. Tab unloading and process limits do, and we can implement those on Chromium.
3. **Suspending tabs "without losing anything" is the hardest feature in the brief.** Freezing loses nothing but keeps the memory. Discarding frees the memory but, through plain CEF, loses the back/forward history and some page state. The design must use freezing as the default tier and treat discarding as a deliberate, guarded step (§8.5).

---

## 1. Method and confidence

- Engine internals are described from the public architecture documents of the Chromium, Firefox and Servo projects, plus current (late-2026) project status found by web search (sources in §13).
- Every capability claim about CEF has a spike in §11 that confirms or disproves it. Nothing here has been benchmarked yet. **The numbers in §10 are hypotheses to test, not promises.**
- Dia, Firefox, Brave and Chrome are references for *behaviour*. We copy no code, branding, names or visual identity.

---

## 2. Challenging the assumptions

### 2.1 Where browser memory actually goes

In a Chromium-family browser with a few dozen tabs, the memory usually breaks down like this (order of magnitude, varies by workload):

| Process | Typical share | Who controls it |
|---|---|---|
| Renderer processes (Blink DOM, layout, V8 heaps, decoded images) | **Large majority** | The engine. *Which* renderers exist and in what state is a browser-level policy decision |
| GPU process (textures, tiles, compositor) | Significant | The engine. Influenced by the number of visible surfaces and hidden-tab policy |
| Network service, storage, audio, utility processes | Small to moderate | The engine |
| Browser process (UI, tab model, session, our services) | Small | **Us** |

**Consequence:** a perfect Rust browser process saves perhaps tens of MB. A lifecycle policy that keeps 47 of 50 tabs frozen or discarded saves *gigabytes*. That's where to put the engineering effort. Rust is the right tool for it because the policy engine is concurrent, stateful and long-running — exactly where memory-safety and data-race bugs cause crashes after hours of use.

### 2.2 What "Firefox-style memory management" can and can't mean

What Firefox does well, and whether we can bring it over:

| Firefox capability | Can we get it on Chromium? | How |
|---|---|---|
| Tab unloading under memory pressure (since Fx 93) | **Yes** | Rust lifecycle manager + CEF (close and recreate) + CDP |
| A cap on content-process count (on top of site isolation) | Partially | Chromium flags (`--renderer-process-limit`, a soft cap) plus our own policy. Site isolation sets a floor (§2.3) |
| `about:memory` / `about:processes` transparency | **Yes, and better** | Rust metrics service + UI with a per-tab and per-site breakdown |
| mozjemalloc, SpiderMonkey GC, cycle collector | No (engine internals) | Chromium's equivalents (PartitionAlloc, V8 Orinoco GC, Oilpan) are comparable. Neither engine is decisively better per tab |
| Stylo / WebRender (already Rust) | No | Engine internals. Irrelevant to our Rust strategy |

### 2.3 Site isolation is a floor, not a dial

Chromium (and Firefox with Fission) runs cross-site documents in separate processes to defend against Spectre-class side channels and compromised renderers. **We will not disable it** — the brief says "never compromise sandboxing for performance". The consequence is a minimum number of processes for a given set of open sites, at roughly 10–30 MB of fixed overhead each **[verify]**. The way to reduce process count while staying safe is to **not keep processes alive for tabs the user isn't using**. That brings us back to lifecycle policy.

### 2.4 "Suspend without losing anything" has three different meanings

| Tier | Memory freed | CPU freed | State kept | Available through plain CEF? |
|---|---|---|---|---|
| Throttle (hidden) | ~0 | Partial (Chromium already throttles timers in hidden tabs) | Everything | Yes (hide the view) |
| **Freeze** | ~0 by itself; **some** with a forced GC/purge | ~All | Everything (the process stays alive) | Yes, via CDP `Page.setWebLifecycleState` + `Memory.*` **[verify]** |
| **Discard** | Nearly all of the tab's renderer memory | All | Only what we snapshot | Close + recreate. **The back/forward list is lost** unless we patch CEF to expose navigation-entry restore (Chromium has it internally) |

Even Chrome's own discarding is not perfectly lossless. Chromium can restore some form-field state from the session-history entry, but in-memory JS state — an unsaved editor buffer in a web app, a WebSocket session, a playing video's position — is gone. **Policy rule:** never discard a tab that shows signs of user work (it registered `beforeunload`, form fields were edited, there is a pending upload, it has an active media/RTC/WebUSB session, DevTools are open, it's pinned or the user exempted it). See §8.5.

### 2.5 "Rust for networking" — the right scope

Replacing Chromium's `//net` (HTTP/1.1/2/3, QUIC, TLS, cert verification, HSTS, HTTP cache, proxy resolution, CORS, cookie partitioning) with a Rust stack such as hyper/reqwest/rustls would mean years of work and a regression in security and compatibility. Pages could also no longer be inspected in DevTools' network panel. CEF *does* allow serving requests ourselves (`CefResourceHandler`), which is exactly why the boundary has to be decided on purpose:

- **Chromium keeps:** all page and subresource loads, the cache, TLS, cookies and storage.
- **Rust owns:** request *policy* (block, allow, redirect, header rewrite, HTTPS upgrade, per-site rules), request telemetry for the memory and privacy dashboards, and **all browser-originated traffic** (filter-list updates, update checks, optional sync) via `reqwest` + `rustls`.

### 2.6 "Not another Chromium reskin"

Brave, Edge, Vivaldi, Arc and Dia all use Blink. What separates a reskin from a real browser is who owns the **browser layer**: the process and lifecycle policy, request filtering, session model, the DevTools integration and the update pipeline. In this plan, Rust owns that layer. Engine *diversity* is a separate, worthwhile goal that the `Engine` trait keeps open for Servo (§4.5).

### 2.7 The security-update treadmill is permanent

Every Blink-based browser has to ship Chromium security fixes, often within days for exploited zero-days, roughly every 4 weeks plus emergency releases. CEF tracks Chrome stable, so a prebuilt-CEF browser needs an **auto-updater and a release pipeline from the first public build**. Each step deeper (patched CEF, then a fork) makes every rebase more expensive. This is the main reason to delay the fork.

### 2.8 Licensing and platform constraints that are easy to miss

- **Proprietary codecs (H.264/AAC):** standard CEF binary distributions are built *without* them **[verify]**. Many video sites need a custom CEF build with `proprietary_codecs=true`, which raises patent-licensing questions that depend on the distribution model.
- **DRM (Widevine):** needs a licence agreement with Google and, on macOS/Windows, signing through a provider (for example castLabs EVS). Without it, Netflix-class streaming won't work.
- **Extensions:** MV2 is gone from the Chrome ecosystem as of 2026 (Web Store purge of 31 Aug 2026). CEF supports Chrome extension APIs only for "Chrome-style" windows, not the custom-UI "Alloy-style" views we'd use. **Extension compatibility may be the feature that eventually forces a fork.** Native ad blocking removes the most important reason users install extensions.
- **Password manager, autofill, sync and Safe Browsing** are Chrome features that **CEF doesn't include** **[verify per feature]**. They have to be built, integrated (for example Bitwarden through its native API), or deferred.
- **C++ is unavoidable.** Rust-first, yes. But CEF patches, and any fork, are C++ work inside Chromium. The team needs at least one person comfortable in Chromium's codebase by Phase 4.

---

## 3. What we take from each reference browser

| Browser | Take | Leave behind | How it maps to our architecture |
|---|---|---|---|
| **Dia** (The Browser Company, Chromium-based) | Calm, minimal chrome; a sidebar-first tab model; fast command-bar navigation; smooth transitions | Its AI-assistant scope (out of our brief), its look | UI layer; Rust tab/workspace model |
| **Firefox** | Tab unloading, process caps, `about:memory`-style transparency, containers (isolated identities) | Gecko itself (§4.3) | Memory manager, metrics service; workspaces optionally backed by isolated `CefRequestContext`s |
| **Brave** | On by default: network-level ad/tracker blocking (adblock-rust), cosmetic filtering, pop-up blocking, third-party cookie blocking, fingerprinting defences, per-site Shields | Crypto/rewards features; deep Blink patches *until* we fork | Privacy engine (the same `adblock` crate Brave uses), network policy hook |
| **Chrome** | DevTools front end, CDP, process-per-site isolation, the sandbox | Google service integrations | DevTools bridge (Rust ↔ CDP); the engine's sandbox as-is |

---

## 4. Engine comparison

### 4.1 Criteria (weighted for this project)

1. **Web compatibility** (this is a daily browser) — critical
2. **Control of lifecycle and memory** reachable from our code — critical (the differentiator)
3. **DevTools quality** + programmatic protocol — high (explicit requirement)
4. **Rust integration path** — high
5. **Security posture and update burden** — high
6. **Integration cost and time to MVP** — high
7. Extension ecosystem — medium
8. Cross-platform parity (Windows/macOS/Linux) — medium-high

### 4.2 Chromium / Blink / V8

- **Process model:** a browser process plus sandboxed renderers (site-per-process), a GPU process, a network service, storage and utility processes. Mojo IPC between them. A crashed renderer kills only its tabs. A spare renderer is pre-spawned to make navigation faster (a memory cost we may tune).
- **Rendering pipeline:** parse → style → layout → pre-paint → paint → commit → raster (GPU) → composite (viz). Off-main-thread compositing and scrolling give smooth scrolling even while JS is busy. Already GPU-accelerated.
- **Memory:** PartitionAlloc is the allocator throughout. Oilpan garbage-collects Blink's C++ objects. V8 uses generational, concurrent GC (Orinoco) with pointer compression. **Lifecycle building blocks already in the engine:** background timer throttling, intensive wake-up throttling for long-hidden pages, the Page Lifecycle API (`freeze`/`resume`, `document.wasDiscarded`), back/forward cache, tab discarding (Chrome's Memory Saver uses it), and memory-pressure signals.
- **DevTools / CDP:** the most complete browser debugging protocol available: DOM, CSS, Runtime, Debugger, Network (including `Network.replayXHR`, `emulateNetworkConditions`), Fetch interception, Performance, HeapProfiler, Memory, Storage, Emulation, Page lifecycle. The DevTools front end is open source and ships with CEF.
- **Rust in Chromium:** Chromium officially accepts Rust third-party libraries in its build. That matters if we fork later: our Rust crates could be linked directly into a forked browser, as Brave does with adblock-rust.
- **Embedding:** CEF (mature, used by Spotify and many desktop apps and game launchers), the Content API (as Electron uses), or a full fork (Brave's "brave-core" overlay model).
- **Weaknesses:** a large memory floor per process, the update treadmill, Google's control of the platform (the MV3 transition is the cautionary example).

### 4.3 Firefox / Gecko

- **Strengths:** a lot of Rust already in the engine (Stylo, WebRender, many components), mature tab unloading, excellent memory tooling, an independent engine (good for the web's health), and MV2 extensions still supported.
- **Process model:** Fission (site isolation) on by default since Fx 95. Content processes are capped and reused more aggressively than Chromium's defaults. A separate GPU/RDD/socket process depending on the platform.
- **Memory:** mozjemalloc, SpiderMonkey's incremental/generational GC plus a cycle collector for DOM↔JS cycles. Per-tab memory is broadly comparable to Chromium. Firefox's reputation for long sessions comes largely from unloading and process caps.
- **The blocker — embedding:** there is **no supported desktop embedding API** (GeckoView is Android-only, and older desktop embedding efforts were abandoned). The realistic path is a **Firefox fork** (Zen and Floorp take this route). Its UI is Firefox's own front end (JS/HTML/XUL), so a Rust shell would be far less central. DevTools would be Firefox DevTools, which are good but not Chrome DevTools. Firefox also **removed its experimental CDP implementation in 2024** in favour of WebDriver BiDi.
- **Verdict:** the best choice if engine independence and MV2 extensions mattered more than Chrome-class DevTools and a Rust-owned shell. With the stated priorities, it ranks second.

### 4.4 WebKit (WKWebView / WebKitGTK / WPE)

- Good, efficient engine. WPE is purpose-built for embedding, *on Linux*.
- No single cross-platform embedding story: macOS only through WKWebView (limited control), Windows support is marginal, Linux through WebKitGTK/WPE. Web Inspector is capable but not CDP. Not viable as the one engine across three operating systems.

### 4.5 Servo (Rust)

- **Status (late 2026):** first crates.io release (`servo` 0.1.0, April 2026) with a `ServoBuilder` / `WebView` embedding API that the project calls the supported embedding path. Releases continue (0.8.0, Nov 2026, per Wikipedia **[verify]**). The project itself still describes Servo as experimental or a prototype.
- **Pros:** Rust end to end, so no FFI boundary for most of the stack, and a modern parallel architecture (Stylo, WebRender came from it). An embedding API designed for exactly what we want to do.
- **Cons:** web compatibility is not yet at daily-driver level for the long tail of sites. No Chrome-class DevTools. No extensions, DRM or mature multi-process sandboxing comparable to Chromium **[verify current state]**.
- **Verdict:** not the v1 engine. **Make it a planned second backend:** keep the `Engine` trait engine-neutral, and run Servo in CI as a test of the abstraction and as a future "lightweight mode" for simple pages.

### 4.6 Ladybird and other independent projects

- **Ladybird:** first alpha on 23 Nov 2026 (macOS/Linux). Beta targeted for 2027, stable for 2028. Written in C++ (not Rust), no embedding API for our purposes. Worth following, not building on.
- **Rust UI/rendering projects** such as Blitz (Dioxus) are HTML/CSS renderers without a full JS engine — not browser engines.
- **Firefox forks** (Zen, Floorp) show demand for a Dia/Arc-style UX on a non-Chromium engine. Useful UX references.

### 4.7 System WebView (Tauri / wry)

Tauri renders through WebView2 (Chromium) on Windows, WKWebView on macOS and WebKitGTK on Linux.

- **For page content:** rejected. Three engines with different behaviour; no control of tab processes, freezing or discarding; uneven request interception (WKWebView offers only declarative content rules); inconsistent DevTools; no per-tab memory attribution. A browser built this way can't deliver the memory differentiator.
- **For the UI:** possible, but it would add a *second* engine instance next to CEF, duplicating memory and runtime. Using CEF itself for a web-based UI strictly beats it (§7).
- **What we can reuse:** the Tauri ecosystem's lower-level crates (`tao`/`winit` windowing, `cef-rs` itself comes from the tauri-apps organisation).

### 4.8 Scorecard

Scored 1 (poor) to 5 (excellent) for *this project's* requirements.

| Criterion (weight) | Chromium via CEF | Chromium fork | Gecko fork | WebKit | Servo | System WebView |
|---|---|---|---|---|---|---|
| Web compatibility (×3) | 5 | 5 | 5 | 4 | 2 | 4 |
| Lifecycle/memory control from our code (×3) | 3 → 4 with patches | 5 | 4 | 2 | 4 | 1 |
| DevTools + protocol (×2) | 5 | 5 | 3 | 3 | 1 | 2 |
| Rust integration (×2) | 4 | 4 | 3 | 2 | 5 | 3 |
| Security / update burden (×2) | 4 | 2 | 2 | 3 | 2 | 4 |
| Time to MVP (×2) | 4 | 1 | 2 | 2 | 3 | 5 |
| Extensions (×1) | 2 | 4 | 4 | 1 | 1 | 1 |
| Cross-platform (×1) | 5 | 5 | 5 | 2 | 3 | 3 |
| **Weighted total (max 80)** | **65** (68 with patches) | 63 | 56 | 41 | 44 | 47 |

The fork wins on control but loses on cost and update burden. Hence the staged plan: **start with CEF, keep the fork as a planned escalation.**

---

## 5. Chromium integration strategies

| Strategy | Control | Build/infra cost | Rebase cost per Chrome release | Time to MVP | Notes |
|---|---|---|---|---|---|
| **A. Prebuilt CEF + `cef` crate** | Public CEF API + Chromium switches/features + CDP | Low (download binaries) | Low (bump the crate version) | **Fastest** | No proprietary codecs in standard builds **[verify]** |
| **B. CEF built from source + our patch set** | A + whatever we expose in small patches | High: Chromium-class build machines (many cores, ≥64 GB RAM, ~100+ GB disk per checkout **[verify]**), multi-hour clean builds | Medium (keep patches small) | +1–2 months on top of A | Needed for codecs, lossless discard, deeper lifecycle hooks |
| **C. Full Chromium fork (brave-core model)** | Everything | High + permanent engine team | **High**, every 4 weeks | Slowest | Needed for farbling-grade fingerprint defence, MV2/extension policy, Chrome-style extension APIs in a custom UI |
| D. Content API (Electron-style, no CEF) | Between B and C | Like B/C | High | Slow | No advantage over B for us |

**Recommendation:** **A for spikes and the MVP, B as soon as codecs or lossless discard are required (expected in Phase 3–4), C only when a must-have feature is blocked and the team can staff an engine group.** Every Rust component talks to the engine through the `Engine` trait, so moving A → B → C changes one adapter crate.

---

## 6. What Rust can own vs. what needs the engine

Legend: **R** = pure Rust logic · **CEF** = public CEF API · **CDP** = DevTools protocol over CEF's in-process channel · **SW** = Chromium switch/feature/pref · **P** = needs a CEF patch (strategy B) · **F** = realistically needs a fork (C).

### 6.1 Memory and resource management (the priority)

| Feature | Mechanism | Notes |
|---|---|---|
| Tab model, activity tracking, scoring | R | Pure, deterministic, unit-testable with simulated time |
| Background tab suspension (freeze) | CDP `Page.setWebLifecycleState` (verified in S2) + R policy | Process stays alive; timers stop; memory stays (S2) |
| Memory reclaim on frozen tabs | CDP `HeapProfiler.collectGarbage` before the freeze | S2: reclaims only collectable garbage. **Not** `Memory.forciblyPurgeJavaScriptMemory`, which leaves the page permanently paused |
| Memory-aware unloading (discard) | CEF close + recreate; R snapshot | Back/forward list lost → **P** to restore navigation entries |
| Smart restoration (predictive pre-warm) | R (usage model) + CEF create | e.g. pre-restore the next tab in a group the user is cycling through |
| Background CPU optimisation | Engine throttling (built in) + CDP `Emulation.setCPUThrottlingRate` for heavy background tabs + R policy | Never throttle tabs that are playing audio or in calls |
| Per-tab/per-process memory monitoring | R: OS APIs (Linux `smaps_rollup` PSS, macOS `phys_footprint`, Windows private working set) + renderer PID map | **Renderer PID ↔ tab mapping:** our helper binary *is* the renderer subprocess, so Rust code inside it reports `getpid()` per browser/frame **[verify]** |
| JS heap / DOM metrics per tab | CDP `Performance.getMetrics`, `Memory.getDOMCounters` | Cheap enough to sample every 30–60 s in the background **[verify cost]** |
| Detecting resource-heavy sites | R: per-site (eTLD+1) rolling profile of CPU/memory | Feeds policy ("discard sooner") and UI badges |
| Leak investigation (pages) | R: flag monotonic heap growth in background tabs; offer "reclaim"; DevTools Memory panel for developers | |
| Leak investigation (our code) | R tooling: `dhat`/heaptrack in soak CI; `tracing` spans | Allocator shim interplay with Chromium in the browser process **[verify]** before any custom `#[global_allocator]` |
| Renderer process count/reuse tuning | SW (`--renderer-process-limit`, spare-renderer behaviour) | Measure only. Never weaken site isolation |
| Efficient caching | Engine HTTP cache (configure size/location per profile) | Don't reimplement |
| Efficient long sessions | R: session journal compaction, bounded in-memory history, periodic metrics | |

### 6.2 Privacy

| Feature | Mechanism | Notes |
|---|---|---|
| Network ad/tracker blocking | CEF `CefResourceRequestHandler::OnBeforeResourceLoad` (IO thread) + `adblock` crate | Must answer in microseconds. Coverage of service-worker, prefetch and WebSocket requests **[verify]** |
| Cosmetic filtering + scriptlets | Renderer helper / CDP isolated-world injection + `adblock` cosmetic rules | |
| Pop-up blocking | CEF `OnBeforePopup` (has a `user_gesture` flag) + R per-site rules | |
| Third-party cookie controls | SW/prefs on `CefRequestContext` + engine cookie partitioning (CHIPS) | Use the engine's mechanisms; don't rewrite headers ourselves |
| HTTPS upgrade, DNS-over-HTTPS | SW/prefs | Built into Chromium |
| Fingerprinting protection (basic) | Prefs + CDP emulation (UA reduction, timezone, etc.) + injected JS | JS shims are detectable and partial. Be honest in the UI about that |
| Fingerprinting protection (Brave-grade farbling) | **F** (Blink patches) | Deferred until a fork |
| Malicious-site protection | R: local blocklists (phishing/malware feeds) + optional Safe Browsing Update API (needs licensing/terms review) | Chromium's Safe Browsing isn't in CEF **[verify]** |
| Per-site settings | R (profile store) applied through the hooks above | |
| Private browsing | CEF in-memory `CefRequestContext` (empty cache path) + R (no history/session writes) | |
| Filter-list management | R: fetch (reqwest/rustls), verify, compile, hot-swap the engine via `arc-swap` | No lock on the IO thread |

### 6.3 Developer tools

| Feature | Mechanism |
|---|---|
| Elements, Console, Sources/debugger, Network (headers, payloads, previews, WebSockets, filtering/search), Performance, Memory, Application (cookies/storage), device mode, throttling | **Free:** the Chromium DevTools front end bundled with CEF, over CDP |
| Docked DevTools inside our UI | Host the DevTools front end in our own view and bridge it to the target with CEF's in-process CDP (`SendDevToolsMessage` / `AddDevToolsMessageObserver`) — Rust bridge **[verify]** (CEF's own DevTools popup is Chrome-style only) |
| API request replay | `Network.replayXHR` + a "Replay/Edit & resend" panel in our UI using captured request data |
| Custom panels: tab lifecycle, privacy log, per-site memory | Our own front end, fed by the Rust services — a real differentiator for developers |
| Remote debugging (`--remote-debugging-port`) | Off by default, localhost only, explicit toggle (it gives full control of the browser) |

### 6.4 UI and shell

| Feature | Mechanism |
|---|---|
| Tabs (vertical/horizontal), groups, workspaces, session restore, themes | R model + UI layer |
| Workspace isolation (container-style) | Optional `CefRequestContext` per workspace (separate cookies/storage). Memory overhead **[verify]** |
| Fast tab switching | Keep N recent tabs live (unfrozen); cache thumbnails; restore frozen tabs before discarded ones |
| Crash isolation and recovery | Engine (per-process) + CEF `OnRenderProcessTerminated` + R recovery policy + crash reporting (CEF ships Crashpad) |

---

## 7. UI technology evaluation

### 7.1 The real constraint: compositing page content with UI

CEF can draw page content in two ways:

- **Windowed:** CEF owns a native child window (HWND/NSView/X11/Wayland surface) placed inside ours. Fully GPU-accelerated, best input/IME and **native accessibility out of the box**. Downside: our UI can't draw *over* content in that window, so overlays like a command palette need separate popup windows or must be designed around it.
- **Off-screen (OSR):** CEF hands us frames (or shared GPU textures) to composite ourselves. Total visual freedom. Downsides: we must forward all input and IME, **screen-reader accessibility for page content is largely our problem**, some GPU paths are lost, and extra latency is possible.

**Accessibility is not optional for a general-purpose browser, so page content will be windowed.** That is true whichever UI toolkit we choose.

### 7.2 Options

| Option | Idle memory cost | Polish / animation velocity | Accessibility | Integration with windowed CEF | Rust share | Risk |
|---|---|---|---|---|---|---|
| **Web UI in CEF** (TypeScript + a light framework such as Solid/Svelte, served from a custom privileged scheme) | One extra renderer process (≈ tens of MB **[verify]**) | **Best** (CSS animations, a mature ecosystem; Vivaldi works this way) | Good (Chromium a11y) | Natural: UI and content are both CEF views | Logic stays in Rust; UI is a thin view | Must harden the privileged UI page (strict CSP, no remote code, typed IPC) |
| **Slint** (Rust, declarative, retained, GPU or software renderer) | Low | Good, improving | Good (AccessKit) | Child-window embedding via raw window handles | High | Licence terms (royalty-free/GPL/commercial) need review; smaller ecosystem |
| **Iced** (Rust, Elm architecture, wgpu) | Low–moderate (wgpu/driver baseline) | Moderate; animation support still maturing | Improving | Same as Slint | High | API churn between versions |
| **egui** (immediate mode) | Low | Great for tools, weaker for a "Dia-polished" consumer look | AccessKit | Same | High | Continuous redraw needs care to avoid idle CPU; aesthetics |
| **GPUI** (Zed) | Low | High | Limited **[verify]** | Unproven for this use | High | Not designed as a general-purpose toolkit |
| **Tauri (system WebView)** | A second engine | Best | Good | **Poor**: two engines in one app | Medium | Rejected (§4.7) |

### 7.3 Recommendation

Don't decide by preference: **run spike S4** (§11) building the same tab strip, sidebar and omnibox in (1) CEF web UI and (2) Slint (Iced as fallback), and measure:

- idle memory delta (PSS), cold-start-to-interactive, input-to-paint latency, animation frame times under load, screen-reader usability, developer time per feature.

**Current lean: CEF web UI.** The memory difference between the two is likely small compared with page content (§2.1), and the web UI gives the shortest path to Dia-level polish with accessibility already handled. Rust stays meaningful because **every piece of state and logic lives in the Rust core** and the UI is a pure view over a typed, versioned IPC schema. If S4 shows the web UI costs much more than expected (say >60 MB or >150 ms of startup **[threshold to confirm]**), choose Slint.

---

## 8. Proposed architecture

### 8.1 Process view

```
┌───────────────────────────── Browser process (our Rust binary) ─────────────────────────────┐
│                                                                                             │
│  Rust core (tokio runtime + dedicated threads)                     CEF browser-side         │
│  ┌──────────────┐ ┌──────────────┐ ┌──────────────┐               ┌──────────────────────┐ │
│  │ Shell /      │ │ Tab Manager  │ │ Memory       │  Engine trait │ rb-engine-cef        │ │
│  │ Window mgr   │ │ (model, grps,│ │ Manager      │◄─────────────►│ (all unsafe FFI;     │ │
│  └──────────────┘ │  workspaces) │ │ (policy)     │               │  thread-affine       │ │
│  ┌──────────────┐ └──────────────┘ └──────────────┘               │  handles, CDP bridge)│ │
│  │ Privacy Eng. │ ┌──────────────┐ ┌──────────────┐               └──────────┬───────────┘ │
│  │ (adblock)    │ │ Network Pol. │ │ Process Mgr  │                          │             │
│  └──────────────┘ └──────────────┘ └──────────────┘                          │             │
│  ┌──────────────┐ ┌──────────────┐ ┌──────────────┐                          │             │
│  │ Profile/     │ │ DevTools     │ │ Metrics      │                          │             │
│  │ Session store│ │ bridge (CDP) │ │ (OS sampler) │                          │             │
│  └──────────────┘ └──────────────┘ └──────────────┘                          │             │
└──────────────────────────────────────────────────────────────────────────────┼─────────────┘
         ▲ typed IPC (UI schema)                                    Chromium Mojo IPC (engine)
         │                                                                     │
┌────────┴──────────┐  ┌──────────────────────┐ ┌───────────┐ ┌───────────────┐│┌────────────┐
│ UI view           │  │ Renderer processes   │ │ GPU proc. │ │ Network svc.  │││ Utility /  │
│ (CEF web UI or    │  │ (sandboxed; our Rust │ └───────────┘ └───────────────┘││ storage    │
│  Slint, per S4)   │  │  render-helper code: │                                │└────────────┘
└───────────────────┘  │  PID report, isolated│◄───────────────────────────────┘
                       │  world snapshotting) │
                       └──────────────────────┘
```

### 8.2 Components → crates

| # | Component | Crate(s) | Responsibilities | Key interface |
|---|---|---|---|---|
| 1 | Browser shell | `rb-shell`, app binary | Windows, app lifecycle, commands, routing UI↔core | `Command` / `Event` enums over `rb-ipc` |
| 2 | Tab manager | `rb-tabs` | Tabs, groups, workspaces, ordering, pinning, activity timestamps | `TabId` (slotmap keys), `TabStore` |
| 3 | Memory manager | `rb-lifecycle`, `rb-metrics` | Pressure detection, scoring, the tier state machine, snapshots, exemptions | `fn plan(&Snapshot, Instant) -> Vec<LifecycleAction>` (pure) |
| 4 | Network manager | `rb-netpolicy`, `rb-http` | Request decision pipeline, request telemetry, browser-originated HTTP | `fn decide(&RequestInfo) -> Decision` (lock-free) |
| 5 | Privacy engine | `rb-privacy` | Filter lists, adblock engine, cosmetics, per-site shields, fingerprint settings | Snapshots swapped with `ArcSwap<Engine>` |
| 6 | DevTools integration | `rb-devtools` | CDP sessions, docked front-end bridge, custom panel data | `CdpSession` (async request/response + event stream) |
| 7 | Settings & profiles | `rb-profile` | Preferences, profiles, history, session journal (SQLite/WAL via `rusqlite`) | `ProfileStore`, `SessionJournal` |
| 8 | Process manager | `rb-process` | Renderer/GPU crash handling, restart policy, PID map, CPU accounting | Events from the engine adapter |
| — | Engine abstraction | `rb-engine` (trait), `rb-engine-cef` (impl), later `rb-engine-servo` | Create/destroy/freeze/navigate views, request hooks, CDP transport | `trait Engine` + `trait View` |
| — | Shared types/IPC | `rb-core`, `rb-ipc` | IDs, errors, the UI schema (TS types generated with `ts-rs` or `specta`) | Versioned messages |

### 8.3 Threading and async model

- **CEF owns its threads** (UI, IO, file, renderer-side main). CEF objects are thread-affine. The adapter wraps them in `!Send` handles and only touches them through `post_to(CefThread::Ui, ...)` — the type system enforces the thread rules.
- **The Rust core runs on a tokio runtime** (I/O, timers, persistence, filter updates) plus a small set of dedicated threads. Core ↔ adapter communication uses bounded channels (back-pressure, no unbounded queues in a long-running process).
- **Hot path:** `OnBeforeResourceLoad` runs on CEF's IO thread for *every* request. It reads an `ArcSwap` snapshot of the privacy/policy engine, so it never waits on a list update, with a budget of a few µs (benchmarked with `criterion`). *Update (S3):* ≈2.6 µs mean per request with EasyList + EasyPrivacy. `adblock` takes one uncontended internal mutex per check, so the path is wait-free in practice but not strictly lock-free.
- **Policy is pure:** the lifecycle planner takes an immutable snapshot and returns actions. It never calls the engine directly. That makes it deterministic, property-testable (`proptest`), and able to replay recorded sessions for tuning.

### 8.4 IPC boundaries

| Boundary | Transport | Rules |
|---|---|---|
| UI ↔ core | CEF process messages / message router (web UI) or direct calls (native UI) | Typed serde schema, version field, only accepted from the privileged UI origin; the UI never gets file or network access directly |
| Core ↔ renderer helper | `CefProcessMessage` | Minimal: PID report, page-signal hints (form dirty, beforeunload). Treat as **untrusted** (a renderer may be compromised): validate, rate-limit, never grant privileges because of it |
| Core ↔ page (CDP) | CEF in-process DevTools channel | Our own sessions are separate from the user's DevTools sessions |

### 8.5 Tab lifecycle state machine

```
             activate                     hidden > T1                 idle > T2 / pressure≥moderate
 ┌────────┐ ───────────► ┌────────┐  ─────────────────► ┌──────────┐ ─────────────────────────► ┌────────┐
 │Unloaded│              │ Active │                     │ Hidden   │                            │ Frozen │
 │(lazy)  │ ◄─────────── │        │ ◄───────────────────│(throttled│ ◄──────────────────────────│ (+purge)│
 └────────┘   restore    └────────┘   activate          └──────────┘   activate (fast, lossless)└────┬───┘
      ▲                                                                                            │
      │                         restore from snapshot (slower; history lost until patch P1)          │ idle > T3 /
      └────────────────────────────────────── ┌───────────┐ ◄───────────────────────────────────────┘ pressure≥critical
                                              │ Discarded │      (only if not exempt)
                                              └───────────┘
```

- **Exemptions from Frozen:** audio playing, active WebRTC/WebUSB/WebSerial/Bluetooth/geolocation-watch, pending downloads/uploads, DevTools attached, pinned with the "never sleep" setting, per-site allowlist.
- **Extra exemptions from Discarded:** `beforeunload` registered, edited form fields (signalled by the renderer helper), un-snapshottable state flags, the user typed on the page in the last N minutes.
- **Snapshot on discard:** URL, title, favicon, thumbnail, our own record of navigation history, scroll position, and **non-sensitive** form values captured in an isolated world (excluding `type=password`, `autocomplete=cc-*`/`one-time-code` and similar). Encrypted at rest with a key from the OS keychain. Restore replays scroll and form values once the page loads; a site can opt out.
- **Pressure inputs:** OS memory-pressure signals (macOS dispatch source, Windows memory resource notifications, Linux PSI `/proc/pressure/memory`), total browser footprint against a user-visible budget, battery state.
- **Scoring (initial, to be tuned with recorded sessions):** time since last active, how often the tab is revisited, group/workspace activity, current memory footprint, per-site heaviness, restore cost (how long the site takes to load). Discard the tabs with the highest "memory saved per expected annoyance" first.
- **Patch P1 (strategy B):** expose Chromium's navigation-entry serialisation and restore through CEF, so discarded tabs get back their full back/forward list and the engine-native form state. This is the first CEF patch to plan.

### 8.6 Privacy pipeline

```
request ─► OnBeforeResourceLoad (IO thread)
             │  1. per-site shields lookup (ArcSwap map)
             │  2. adblock network rules (adblock crate)  ──► block / redirect (resource replacement) / allow
             │  3. HTTPS upgrade / header policy
             └─► telemetry ring buffer (lock-free) ─► privacy log, DevTools panel, per-site stats
document ─► renderer helper / CDP isolated world: cosmetic CSS + scriptlets
popup     ─► OnBeforePopup: user gesture? per-site rule? ─► allow / block (+ UI hint)
```

### 8.7 Persistence and crash recovery

- **Session journal:** append-only records (tab open/close/navigate/move) in SQLite (WAL), compacted on idle. After a crash we replay the journal; all tabs come back as *Unloaded* and load lazily, so restoring 100 tabs costs nothing up front.
- **Chromium-owned data** (cookies, cache, IndexedDB, localStorage) stays in each `CefRequestContext` directory. We don't duplicate it.
- **Renderer crash:** sad-tab UI, auto-reload once if the tab was in the background, record the site in the heavy/unstable profile.
- **GPU process crash:** handled by the engine. We record and surface repeated crashes (driver blocklist issues).
- **Our own crash:** Crashpad minidumps (opt-in upload), panic hook with `tracing` context, journal replay on next start.

### 8.8 Security model

- Keep all Chromium sandboxing and site isolation as shipped. Never use `--no-sandbox` or disable site isolation, even in development builds that might ship by accident (enforced by a CI check).
- The privileged UI runs under a custom scheme with a strict CSP and no remote content; IPC handlers authorise by frame origin.
- Treat renderer-originated messages as hostile input.
- Remote debugging off by default.
- Signed, verified auto-updates; reproducible build artifacts where feasible.
- Dependency hygiene: `cargo-deny` (licences, advisories, duplicates), `cargo-audit` in CI, minimal feature flags, an MSRV policy that tracks stable.
- `unsafe` is allowed only in `rb-engine-cef` (and an OS-metrics module if raw syscalls are needed). Each block has a `// SAFETY:` justification; CI runs Miri on pure-Rust unsafe-adjacent code where applicable and sanitizers in debug builds.

---

## 9. Bottlenecks and risks identified up front

| # | Risk / bottleneck | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | Security-update cadence (Chromium ~4 weeks + emergency fixes) | Certain | High | Automated CEF bump pipeline; updater before first public build; keep the patch set small |
| R2 | Discard isn't lossless with plain CEF (history, JS state) | Certain | High | Freeze-first policy; strict exemptions; snapshot; patch P1 |
| R3 | Request-hook coverage gaps (service workers, prefetch, WebSockets) | Medium | Medium | Spike S3; add a CDP `Fetch` fallback if needed |
| R4 | Per-tab memory attribution is ambiguous (shared processes, OOPIFs) | Certain | Medium | Report per process *and* proportional per tab, like Chrome's Task Manager; document the method |
| R5 | IO-thread latency from the blocking decision | Low | High | Lock-free snapshot, µs-level benchmark gate in CI |
| R6 | Proprietary codecs/DRM | High | High for media users | Plan strategy B early; Widevine licensing decision in Phase 2 |
| R7 | Extension compatibility requires Chrome-style windows or a fork | High | Medium | Native adblock covers the main need; defer; re-evaluate at Phase 4 |
| R8 | Missing Chrome features in CEF (passwords, autofill, sync, Safe Browsing) | High | Medium–High | Decide scope per feature in Phase 2 (build, integrate or defer) |
| R9 | Chromium build infrastructure cost (strategy B) | Certain once B starts | Medium | Budget a build machine/CI; cache with remote builds; rebuild only on CEF bumps |
| R10 | UI choice regret | Medium | Medium | Spike S4 with measurable criteria; the pure-view UI keeps a switch affordable |
| R11 | C++ skills gap for patches | Medium | High in Phase 4 | Hire or train one Chromium-literate engineer before strategy B |
| R12 | `cef-rs` binding maturity/lag | Medium | Medium | It tracks CEF majors (151.x as of Sep 2026); pin versions; be ready to contribute fixes upstream |
| R13 | Our own long-session leaks (event logs, caches) | Medium | Medium | Bounded buffers everywhere; 8-hour soak test in CI weekly |

---

## 10. Benchmark methodology and targets

### 10.1 Harness

- **Rust harness** (`rb-bench`) drives Chrome, Brave and our browser over CDP, and Firefox over WebDriver BiDi. The same scripted workload runs on all of them.
- **Deterministic content:** record a corpus of real pages once and replay it through a local record/replay proxy, so network variance and content changes don't contaminate results. Separate "live web" runs are informational only.
- **Workload corpus:** a fixed mix (news, social, docs/office web apps, video, e-commerce, SPA dashboards, developer docs) with weights published in the repo.
- **Memory metric:** total **PSS** (Linux) / sum of `phys_footprint` (macOS) / private working set (Windows) across the whole process tree, sampled every second. Report the median and p95 over the steady-state window. Shared memory is counted once.
- **Fixed environment:** same machine, a power profile, no other apps, a warmed disk cache policy written down, ≥5 runs per scenario, results with confidence intervals.

### 10.2 Scenarios (from the brief)

| Scenario | Measurement |
|---|---|
| Idle | 1 window, new-tab page, 5 min settle → footprint, CPU % |
| N tabs (10/25/50/100) | Open the corpus round-robin, interact with 3, idle 10/30 min → footprint over time |
| Recovery after suspension | Footprint before freeze/discard → after → after restore; restore latency |
| Startup | Cold and warm: process launch → first paint of the new-tab page; → interactive omnibox |
| Tab-switch latency | Input event → first frame of the target tab (active, frozen, discarded); timed via the compositor frame-presented signal and validated with high-speed screen capture |
| Page load | Navigation start → LCP / load event on the replay corpus |
| CPU | Background CPU-seconds per hour with 50 tabs |
| Battery | Linux RAPL / macOS `powermetrics` / Windows energy estimation, 1-hour scripted session |
| Long session | 8-hour soak with scripted browsing → memory slope (MB/hour), crashes, UI responsiveness |
| Browser comparison | Chrome with default settings **and** with Memory Saver on; Brave defaults; Firefox defaults |

### 10.3 Targets: how they will be set

No absolute targets until baselines exist (milestone **M1-bench**). These are the hypotheses we expect to test, with the reasoning:

- **Idle footprint:** *within* a small margin of Chrome (expect roughly equal, since it's the same engine floor plus our UI). Winning here isn't realistic on Blink, and we won't claim it.
- **50 tabs / 3 active, after 30 min:** materially lower than Chrome's default and *measurably* lower than Chrome with Memory Saver, because freezing and discarding are more aggressive and smarter. The exact percentages get set after M1.
- **Frozen → active switch:** close to an active tab switch (no reload). **Discarded → active:** about one cached page load, with form/scroll state restored for supported fields.
- **Zero user-visible state loss** in a scripted test suite of form-heavy and editor-heavy pages (the exemption rules must hold 100%).
- **Long session:** a near-flat memory slope for our browser process over 8 hours. Any growth gets attributed to a component.

Targets get a "must not regress" CI gate once they're set.

---

## 11. Roadmap with milestones and exit criteria

### Phase 1 (remaining) — feasibility spikes · ≈3–5 weeks for 1–2 engineers

| Spike | Question | Exit criterion |
|---|---|---|
| **S1** CEF + Rust shell | Can `cef` + `winit` host windowed browser views on the primary OS? | Navigate, multiple tabs, clean shutdown, no `unsafe` outside the adapter |
| **S2** Lifecycle primitives | Do CDP freeze/purge and close/recreate work, and how much memory do they actually reclaim per corpus site? Does isolated-world form capture work? | A table of reclaim per site/tier; a list of state that survives |
| **S3** Privacy hook | Request-hook coverage and latency with `adblock` and EasyList/EasyPrivacy | p99 decision latency; a coverage matrix (SW, prefetch, WS, beacon) |
| **S4** UI shoot-out | CEF web UI vs Slint (Iced fallback) | Metrics in §7.3 → ADR 0003 accepted |
| **S5** Attribution | Renderer PID ↔ tab mapping via the helper process | Per-tab footprint matches OS tools within an agreed tolerance |
| **S6** Bench harness v0 | Baseline Chrome/Brave/Firefox on the idle + 25-tab scenarios | Reproducible numbers (variance < agreed %) |
| **S7** Custom CEF build | Cost of strategy B (time, machine, codecs) | A documented build recipe and timing |

**Deliverable:** this study updated with spike results; ADRs accepted.

### Phase 2 — architecture · ≈3–4 weeks

Final crate layout and `Engine` trait; IPC schema v1; lifecycle state-machine spec + simulator; persistence schema; threat model; benchmark suite v1 with M1 baselines and target numbers; scope decisions on codecs/DRM/passwords/sync/extensions; release and update pipeline design.

### Phase 3 — MVP · ≈4–6 months for a small team (2–4 engineers) **[estimate, refine after Phase 2]**

| Milestone | Content | Exit criterion |
|---|---|---|
| M3.1 Shell | Window, omnibox, navigation, tabs (vertical + horizontal), basic themes | Used as a daily browser by the team for 1 week |
| M3.2 Model | Groups, basic workspaces, session journal + crash restore | A kill -9 loses nothing beyond the last second |
| M3.3 Privacy v1 | Network + cosmetic blocking, pop-up blocking, third-party cookie blocking, per-site shields, filter updates | Blocks the same requests as a reference blocker on the test corpus; no measurable load-time regression |
| M3.4 Lifecycle v1 | Throttle + freeze (+ conservative discard with snapshots), memory monitor UI | Zero-state-loss suite passes; reclaim visible in the UI |
| M3.5 DevTools | Docked DevTools, remote debugging toggle | Full Chrome DevTools feature parity for the listed panels |
| M3.6 Ship-ability | Auto-updater, crash reporting, signed builds on the primary OS | CEF bump to release in ≤ 48 h, rehearsed |

### Phase 4 — advanced · rolling

Smart prediction/pre-warm, per-site heavy profiles, CEF patch P1 (lossless discard), codecs build, advanced privacy (fingerprinting tiers), custom DevTools panels (lifecycle, privacy, request replay editor), workspace isolation via request contexts, an extension strategy decision (Chrome-style windows vs fork), richer session management.

### Phase 5 — benchmarking and optimisation · continuous from M1

Full §10 suite on every release candidate; publish methodology and raw data; optimise only what profiling shows.

---

## 12. Decisions needed from you

1. **Team and timeline:** how many engineers, and does anyone have C++/Chromium experience? This decides when strategy B is affordable.
2. **Primary platform for the MVP** (with CI on all three from day one): Windows, macOS or Linux?
3. **Distribution and licence:** open source (which licence?) or proprietary? This affects the Slint licence, the codecs and Widevine.
4. **Media:** is Netflix-class DRM in scope for v1?
5. **Scope of Chrome features CEF lacks:** password manager, autofill, sync — build, integrate or defer?
6. **Extensions:** how important are they relative to staying off a full fork?
7. **Build infrastructure budget** for custom CEF builds (one large build machine or a cloud CI equivalent).

---

## 13. Sources (status checks, late 2026)

- Servo embedding/crate: [servo.org](https://servo.org/), [Simon Willison — Servo crate exploration (Apr 2026)](https://simonwillison.net/2026/Apr/13/servo-crate-exploration/), [Servo 0.1.0 on crates.io (byteiota)](https://byteiota.com/servo-0-1-0-ships-on-crates-io-embeddable-rust-browser/), [Igalia hackfest 2026 — WebView features for Servo](https://github.com/Igalia/webengineshackfest/wiki/2026-Hacking-WebView-features-for-Servo), [Servo (Wikipedia)](https://en.wikipedia.org/wiki/Servo_(software)), [servo/servo](https://github.com/servo/servo)
- CEF Rust bindings: [tauri-apps/cef-rs](https://github.com/tauri-apps/cef-rs), [cef crate on docs.rs](https://docs.rs/crate/cef/latest)
- CEF runtime/style and DevTools: [cef-announce: Chrome runtime / Alloy deprecation](https://groups.google.com/g/cef-announce/c/s1WaovAopFo), [CEF commit — Alloy style in Chrome runtime](https://gitea.it/bcarrella/cef/src/commit/dca0435d2f16c2b80861bae62ce7746a1b6113ea)
- MV2 end of life: [ghacks — Chrome Web Store purges MV2 (Sep 2026)](https://www.ghacks.net/2026/09/01/manifest-v2-is-dead-as-chrome-web-store-permanently-purges-legacy-extensions/), [9to5Google (Jun 2026)](https://9to5google.com/2026/06/15/google-chromes-next-update-will-mark-the-end-of-popular-ad-blockers/), [Chromium extensions group — webRequestBlocking for policy installs](https://groups.google.com/a/chromium.org/g/chromium-extensions/c/Cj3Unti8kiA)
- adblock-rust: [lib.rs — adblock](https://lib.rs/crates/adblock), [Debian tracker — rust-adblock](https://tracker.debian.org/pkg/rust-adblock), [It's FOSS — Firefox ships Brave's adblock engine](https://itsfoss.com/news/firefox-ships-brave-adblock-engine.md)
- Gecko embedding: [Mozilla Connect — Gecko as a CEF alternative (idea thread)](https://connect.mozilla.org/t5/ideas/ability-to-embed-gecko-as-an-alternative-to-chromium-embedding/idi-p/186/highlight/true), [Mozilla wiki — EmbedLite](https://wiki.mozilla.org/Embedding/IPCLiteAPI)
- Ladybird: [ghacks — Ladybird enters alpha (Nov 2026)](https://www.ghacks.net/2026/11/27/ladybird-browser-enters-alpha-bringing-a-fourth-independent-engine-to-the-web/), [Phoronix — Ladybird alpha](https://phoronix.com/news/Ladybird-Browser-Alpha), [ladybird.org](https://ladybird.org/)
