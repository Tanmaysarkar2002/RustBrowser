# ADR 0008: Back/forward history across discards

**Status:** Accepted · **Date:** 2026-12-11

## Context
Ferro discards a tab by closing its browser, and restores it by creating a new browser at the page's URL (ADR 0004, ADR 0005). The new browser starts with one history entry, so Back and Forward stopped working after a tab slept. Chromium's own discard keeps navigation entries, but CEF does not expose it; that is patch P1 (ADR 0001). Until then, the engine needs its own fix that stays out of Chromium.

## Decision
- **Keep the URLs, not the entries.** At discard, the engine reads the browser's history (`GetNavigationEntries`) and keeps the URLs before and after the page (`history::SavedHistory`). It keeps at most 50 on each side, the nearest ones. Only `http`, `https` and `file` URLs are kept.
- **The full history is `back ++ Chromium's entries ++ forward`.** `history_state` reports Back or Forward as available if Chromium or the saved lists can go that way. The shell needs no change: the toolbar buttons, Alt+Left/Right and the command bar all send `GoBack` and `GoForward`.
- **Chromium first.** Inside its own entries, Chromium navigates as usual (bfcache, scroll restore, form state). Only past either end does the engine take over:
  1. fold Chromium's entries into the saved lists;
  2. clear Chromium's history down to the current entry (`Page.resetNavigationHistory`, handled in the browser process);
  3. replace the current entry with the target (`location.replace`, with the URL as a JSON string literal).

  Chromium then has a single entry again.
- **Forward history follows the usual rule.** A new navigation clears it, as in every browser. The engine does not watch navigations for this. The saved forward list counts only while Chromium has a single entry, and any new navigation (a link, a typed address, `pushState`) adds one. CEF's `on_load_start` transition type is not used: CEF passes it with flags combined, and its Rust binding types it as an enum, which cannot represent combined flags.
- **Lifetime.** The saved lists live in the engine's memory, keyed by tab. A later discard folds the earlier lists in. Closing the tab drops them. Their `Debug` output shows only counts. Since ADR 0009 the session saves them encrypted, and a restored tab gets them back as if it had been discarded.

## Alternatives considered
- **Load the target as a new entry (`LoadURL`).** No CDP is needed, but Chromium's history would then be out of order, with the restored page behind the target. It is used only as a fallback on error pages, where no script runs.
- **Rebuild the full history at restore.** That means loading every entry, or restoring entries through CEF, which needs patch P1.
- **Keep history in the core (`rb-tabs`).** This would let sessions save it later. But Chromium is the authority on its own entries, and only the engine can see them. When patch P1 lands, this module goes away instead of moving.

## Consequences
- Back and Forward work across any number of discards. Verified live in Ferro:
  - visit article → form → editor, go back to form, then let the tab be discarded;
  - after restore, back goes to article, forward to form, then editor, and back twice returns to article;
  - the toolbar buttons grey out at each end.
- What a native history entry would keep, and these do not: the page state of a saved entry (scroll position, form fields, POST data) and its title. A POST result is reloaded with GET.
- Tests: `history.rs` unit tests cover capture, stepping each way, a new navigation dropping forward history, steps only past Chromium's ends, URL filtering, the caps, and hidden `Debug` output.
