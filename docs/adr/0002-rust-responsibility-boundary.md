# ADR 0002 — Rust owns policy and the browser layer; the engine owns mechanisms

**Status:** Proposed · **Date:** 2026-12-11

## Context
The brief asks for Rust to be meaningful, not a thin wrapper, and for no unnecessary reinvention. Renderer, GPU and network processes dominate memory (study §2.1), so rewriting engine subsystems in Rust would not deliver the memory goal and would regress security and compatibility.

## Decision
**Rust owns:** the tab/group/workspace model; the lifecycle and memory policy; metrics and attribution; the privacy engine (`adblock` crate) and per-site rules; the request decision pipeline; all browser-originated traffic (`reqwest` + `rustls`); profiles, settings and the session journal (SQLite via `rusqlite`); process supervision and crash recovery; the CDP/DevTools bridge; the code in the renderer-helper subprocess.

**The engine owns:** page loading and the network stack (`//net`, HTTP cache, TLS, cookies, storage), rendering, JS, GPU compositing, the sandbox and site isolation.

**Rules:**
- `unsafe` lives only in `rb-engine-cef` (plus an OS-metrics module if raw syscalls need it), with a `// SAFETY:` comment on every block.
- CEF thread affinity is encoded in types (`!Send` handles, explicit thread posting).
- Policy code is pure (`snapshot → actions`) and engine-agnostic.
- The IO-thread request decision never waits on list updates (`arc-swap` snapshots) and has a µs-level benchmark gate. Measured at ≈2.6 µs per request with EasyList + EasyPrivacy (spike S3). `adblock` takes one uncontended internal mutex per check.
- Messages from renderers are untrusted input.

## Consequences
- ✅ Rust carries the differentiating, long-running, concurrent logic, where memory and thread safety pay off most.
- ✅ Policy is unit- and property-testable with simulated time, and can replay recorded sessions.
- ❌ C++ is still needed for CEF patches and any future fork.
- ❌ FFI boundary cost: keep crossings coarse-grained (batch metrics, no per-frame calls).
