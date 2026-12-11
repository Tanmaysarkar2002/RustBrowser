# ADR 0004 — Tab lifecycle: freeze-first, guarded discard

**Status:** Accepted after spike S2 (rationale corrected, see below) · **Date:** 2026-12-11

## Context
Users must never lose work when a tab is suspended. Through plain CEF, discarding (close + recreate) frees nearly all of a tab's memory but loses the back/forward list and in-memory JS state. Freezing keeps everything but frees little memory unless combined with a purge.

## Decision
Lifecycle tiers: **Active → Hidden (engine throttling) → Frozen (GC, then CDP freeze) → Discarded (snapshot)**, plus **Unloaded** for lazily restored sessions.
- Freezing is the default tier for inactive tabs.
- Discarding happens only on long idleness or real memory pressure, and only for tabs that pass every exemption check: no `beforeunload`, no edited form fields, no active media/RTC/device sessions, no pending transfers, no attached DevTools, not exempted by the user.
- The discard snapshot holds the URL, our navigation record, scroll position and non-sensitive form values (never passwords, payment or OTP fields), encrypted at rest.
- The planner is a pure function `plan(&Snapshot, now) -> Vec<LifecycleAction>`.
- **CEF patch P1** (restore navigation entries) is the first patch planned for strategy B.

## Consequences
- **Closing a discarded tab's browser (found on YouTube and GitHub, fixed 2026-12-11).** The engine called `close_browser` and removed the view in the same turn. For a page with unload or pagehide handlers (corpus page `unload.html`), the browser then never closed: its renderer, about 250 MB for YouTube, stayed alive until shutdown, and reopening the tab started a second one. The engine now:
  - wakes the page (`Page.setWebLifecycleState active`);
  - closes the browser;
  - keeps the hidden view for 300 ms (`CLOSE_GRACE`) or until `on_before_close`, then removes it.

  The browser now closes within a tick. Chromium ends YouTube's renderer about 30 s later, consistent with it waiting for the page's last background requests.
- ✅ No user-visible state loss is a test-enforced invariant (the zero-state-loss suite).
- ❌ Memory savings before P1 are lower than an aggressive discard policy would give.
- ❌ Real reclaim per tier must be measured (spike S2) before the policy thresholds are tuned.

## Update after spike S2 (`docs/spikes/S2-lifecycle.md`)
- **Freezing is the CPU/battery tier, not a memory tier.** A frozen tab kept 97–104% of its PSS, except pages holding garbage, which the GC before the freeze collects. Discarding freed 95–99%.
- So under memory pressure, the planner's discard path does the work. The discard guards and the snapshot are what make it safe, and the form-value snapshot moves to the front of the queue.
- `Memory.forciblyPurgeJavaScriptMemory` is ruled out: it leaves the page permanently paused. Freeze is `HeapProfiler.collectGarbage` followed by `Page.setWebLifecycleState: frozen`.
