# ADR 0010: Private windows

**Status:** Accepted · **Date:** 2026-12-12

## Context
A private window lets someone browse without leaving traces in their profile: no cookies, site data, cache or history after it closes, and no link to the logins of the main window. Since ADR 0009, Ferro writes the session and typed text to disk, so a private window must also stay out of the session. Ferro had a single window, and the shell held it in one global `Shell`.

## Decision
- **One process, more windows.** A private window is a second top-level window in the same browser process, with its own `Shell`: its own tab store, engine, UI views and command bar. The shell keeps a list of windows (`APP: Vec<Shell>`). Each window has a key, which its `Shared` passes back to every callback (shortcuts, UI messages, CDP replies). Closing one window leaves the others open, and Ferro quits when the last one closes.
- **An in-memory profile per private window.** The window's tabs are created with a CEF request context whose `cache_path` is empty. CEF documents this as incognito mode: storage stays in memory, and nothing specific to the profile is written to disk. Chromium never puts two profiles in the same renderer process, so private pages never share a process with main-window pages. Popups opened from a private tab inherit its profile. Each private window gets a profile of its own, so two private windows do not share logins either. If CEF cannot create the profile, the window is not opened. It never falls back to the main profile.
- **Nothing saved.** A private window has no session file and no page-state key (ADR 0006, ADR 0009). Its tabs can still freeze and be discarded to save memory. The snapshots taken on discard stay in that window's memory and go when it closes.
- **Clearly marked.** The window title ends in "Ferro Private". The sidebar shows a "Private" badge and the line "Tabs, cookies, site data and typed text in this window are kept in memory and forgotten when it closes." All three UI pages and the window background are tinted violet.
- **Opening one.** Ctrl+Shift+N, or "New private window" in the command bar.
- **Shared on purpose.** The UI views (the sidebar, toolbar and command bar pages, which hold no user data) use the main profile. The ad blocker's filter engine is shared, because it holds lists, not browsing data. The process-wide privacy switches and preferences apply to both kinds of window. An off-the-record profile inherits the main profile's preferences.

## Alternatives considered
- **A separate `ferro --private` process** with a temporary profile directory. This gives the strongest separation, since even the browser process is separate. But a second browser, GPU and network service costs a few hundred MB, which goes against Ferro's main goal. It would also write a temporary profile to disk and depend on deleting it.
- **One shared private profile for all private windows**, as in Chrome and Firefox. Sites could then link activity across private windows opened at different times, as long as one stays open. Per-window profiles cost little and isolate more.
- **Private tabs inside the main window.** This is easy to confuse with normal tabs, and harder to show which tab is private at a glance. A separate window keeps the rule simple: everything in this window is forgotten.

## Consequences
- Verified live in Ferro, on the corpus page `storage.html` (cookie, localStorage and IndexedDB):
  - a value stored in a private window is visible inside that window;
  - the main window does not see it;
  - a private window opened afterwards starts empty;
  - after the run, the value appears in no file under the user's home directory or `/tmp`;
  - closing the main window leaves a private window open, and closing that one quits Ferro.
- Opening a private window makes Chromium log `NOTREACHED hit. Observers can only be added once!` once. It comes from creating the in-memory profile: it is absent when the same window is created without one. It is not fatal, and everything else behaves as expected. It is left as a known CEF issue, to recheck on CEF updates.
- Tests:
  - the shortcut mapping;
  - the command bar finding "New private window" (also by "incognito");
  - window settings: a private window gets no session, URLs or key, and leaves the main window's share untouched;
  - the sidebar page's badge, note and tint (`ui-tests/sidebar.js`).
- Not covered yet:
  - downloads: Ferro has no download handling. When it arrives, a private window's downloads need their own rules;
  - permission prompts, which are not yet handled for either kind of window;
  - normal second windows (Ctrl+N): the session holds one window, and saving several needs a change to its format;
  - a private window always opens the home page; opening a link in one is not offered yet.
