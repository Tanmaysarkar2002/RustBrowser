# Spike S3 — privacy hook

**Status:** micro-benchmark done; coverage matrix pending (needs the running CEF shell from S1).

## Decision latency (measured)

`cargo bench -p rb-privacy --bench decide` with EasyList + EasyPrivacy (fetched 2026-12-11, 140,811 lines):

| Measure | Result |
|---|---|
| Compile both lists into an engine | 67 ms |
| 8 mixed requests (4 blocked, 4 allowed) | 20.96 µs (95% CI 20.84–21.09) → **≈2.6 µs per request** on average |
| Verdicts | All 8 as expected (GTM, AdSense, Facebook pixel and an analytics collector blocked; CDN, image, font and API calls allowed) |

Machine: the 4-vCPU Linux cloud container used for development; not a reference machine. This is a mean, not p99. A p99 figure will come from timing inside the hook during S1 runs.

**Reading:** CEF's IO thread can afford a few µs per request, even on pages with hundreds of requests. Compiling takes tens of ms, so do it off the IO thread and swap the engine in (this is already how `PrivacyEngine::replace_engine` works).

**Correction to the study (§8.3):** the `adblock` crate's default `single-thread` feature makes its engine non-`Sync`, so we disable it. Even then, each check takes one internal mutex (its regex cache). The IO thread is CEF's only caller, so the mutex is uncontended. The hot path doesn't wait on list updates, but it is not strictly lock-free.

## Coverage matrix (to fill in from S1 runs)

| Request kind | Seen by `OnBeforeResourceLoad`? |
|---|---|
| Subresources (script, image, CSS, font, XHR/fetch) | [verify] |
| Requests from service workers | [verify] |
| Prefetch / preload | [verify] |
| WebSocket handshakes | [verify] |
| `navigator.sendBeacon` / ping | [verify] |
| Requests from extensions (Chrome style only) | [verify] |
