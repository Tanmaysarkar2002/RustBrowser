# ADR 0004 — Tab lifecycle: freeze-first, guarded discard

**Status:** Proposed (pending spike S2) · **Date:** 2026-12-11

## Context
Users must never lose work when a tab is suspended. Through plain CEF, discarding (close + recreate) frees nearly all of a tab's memory but loses the back/forward list and in-memory JS state. Freezing keeps everything but frees little memory unless combined with a purge.

## Decision
Lifecycle tiers: **Active → Hidden (engine throttling) → Frozen (+ GC/purge) → Discarded (snapshot)**, plus **Unloaded** for lazily restored sessions.
- Freezing is the default tier for inactive tabs.
- Discarding happens only on long idleness or real memory pressure, and only for tabs that pass every exemption check: no `beforeunload`, no edited form fields, no active media/RTC/device sessions, no pending transfers, no attached DevTools, not exempted by the user.
- The discard snapshot holds the URL, our navigation record, scroll position and non-sensitive form values (never passwords, payment or OTP fields), encrypted at rest.
- The planner is a pure function `plan(&Snapshot, now) -> Vec<LifecycleAction>`.
- **CEF patch P1** (restore navigation entries) is the first patch planned for strategy B.

## Consequences
- ✅ No user-visible state loss is a test-enforced invariant (the zero-state-loss suite).
- ❌ Memory savings before P1 are lower than an aggressive discard policy would give.
- ❌ Real reclaim per tier must be measured (spike S2) before the policy thresholds are tuned.
