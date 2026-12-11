# ADR 0001 — Rendering engine: Chromium via CEF, staged integration

**Status:** Proposed (pending spikes S1, S7) · **Date:** 2026-12-11

## Context
The browser needs top-tier web compatibility, Chrome-class DevTools, programmatic control of tab lifecycle (the memory differentiator), and a real Rust integration path. Building a new engine is out of scope. Options evaluated: Chromium (via CEF, Content API, or a fork), Gecko (fork only; no desktop embedding API), WebKit, Servo, and system WebViews (Tauri/wry). Study §4–§5.

## Decision
Use **Chromium/Blink + V8 embedded through CEF**, bound with the `cef` crate (tauri-apps/cef-rs), behind an engine-neutral Rust `Engine` trait.

Integration depth is staged:
1. **A — prebuilt CEF** for the spikes and the MVP.
2. **B — CEF built from source with a small patch set** once proprietary codecs or lossless discard (patch P1) are required.
3. **C — full Chromium fork** only if a must-have feature (e.g. farbling-grade fingerprint defence, extension policy in the custom UI) is blocked and an engine team can be staffed.

Servo is kept as a planned future backend; the `Engine` trait must not leak CEF types.

## Consequences
- ✅ Fastest path to a compatible daily browser; Chrome DevTools and CDP come with it.
- ✅ Moving A → B → C changes one adapter crate.
- ❌ Permanent obligation to track Chromium security releases (~4 weeks + emergencies): an updater is required before the first public build.
- ❌ Standard CEF builds lack proprietary codecs; Widevine needs licensing.
- ❌ Chrome extension APIs are available only for Chrome-style windows, so extension support may later force strategy C.
- ❌ Some Chrome features (password manager, autofill, sync, Safe Browsing) are not in CEF and must be built, integrated or deferred.

## Alternatives rejected
- **Gecko fork:** no embedding API; a Rust shell would be peripheral to Firefox's JS/XUL front end; Firefox DevTools (no CDP since 2024) miss the Chrome-class DevTools requirement. Strongest runner-up.
- **Servo (v1):** web compatibility and DevTools not yet at daily-driver level.
- **System WebView:** three engines, no lifecycle control.
- **Chromium fork from day one:** highest control but slowest MVP and highest rebase cost; deferred, not ruled out.
