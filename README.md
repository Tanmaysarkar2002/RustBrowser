# RustBrowser

A memory-efficient, privacy-first, developer-friendly desktop browser. It uses Chromium's engine through CEF, and a **Rust core** owns the browser layer: the tab lifecycle and memory policy, privacy filtering, sessions and profiles, process supervision, and DevTools integration.

> **Status: Phase 1 — feasibility.** No code yet, by design. Feasibility spikes come next.

## Documents
- [Phase 1 feasibility study](docs/01-feasibility-study.md) — engine comparison, Rust integration, UI options, proposed architecture, risks, benchmark method, roadmap.
- [Architecture Decision Records](docs/adr/README.md)

## Recommendation summary
| Area | Choice |
|---|---|
| Engine | Chromium/Blink via CEF (`cef` crate), staged: prebuilt → patched CEF → fork only if required |
| Core | Rust workspace (tokio, `adblock`, `rusqlite`, `arc-swap`, `reqwest`/`rustls`), with `unsafe` confined to the engine adapter |
| Memory | Freeze-first tiered lifecycle with guarded, snapshot-backed discard |
| Privacy | Native network and cosmetic blocking through the CEF request hook + adblock-rust |
| DevTools | Chromium DevTools front end over an in-process CDP bridge, plus custom lifecycle and privacy panels |
| UI | CEF web UI vs Slint, decided by a measured spike |
| Future | Servo as a second backend behind the `Engine` trait |

Reference browsers (Dia, Firefox, Brave, Chrome) are behavioural references only. No code, names or branding are copied.
