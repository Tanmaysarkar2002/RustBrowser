# ADR 0003 — UI technology: decided by measured spike

**Status:** Proposed (pending spike S4) · **Date:** 2026-12-11

## Context
Page content must use CEF **windowed** mode: off-screen rendering would make screen-reader accessibility for page content largely our responsibility. The UI toolkit must therefore coexist with native child windows. The memory difference between UI options is expected to be small next to page content (study §2.1, §7).

## Options
1. **Web UI rendered by CEF** (TypeScript + a light framework, privileged custom scheme, strict CSP, typed IPC to the Rust core).
2. **Slint** (Rust, declarative; licence review needed).
3. **Iced** (Rust, wgpu) as a fallback for option 2.
4. Rejected up front: Tauri/system WebView (a second engine), egui (aesthetics and idle-redraw risk for a consumer UI), GPUI (not a general-purpose toolkit).

## Decision rule
Build the same tab strip, sidebar and omnibox in options 1 and 2, then compare: idle PSS delta, cold-start-to-interactive, input-to-paint latency, animation frame times under load, screen-reader usability, developer time per feature.

**Current lean: option 1.** Choose option 2 if option 1 exceeds the agreed thresholds (placeholder: >60 MB extra idle or >150 ms extra startup; thresholds fixed before the spike runs).

## Consequences (either way)
- All state and logic stay in the Rust core; the UI is a pure view over a versioned schema, which keeps a later switch affordable.
- Overlays over page content (command palette, popovers): CEF Views has overlay views (`Window::add_overlay_view`), so a command bar can sit above windowed page content without off-screen rendering. [verify in S1/S4]
- The design target is the UI concept in `design/ui-concept/`.
