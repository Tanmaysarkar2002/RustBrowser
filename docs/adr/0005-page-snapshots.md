# ADR 0005: Page snapshots before discard

**Status:** Accepted · **Date:** 2026-12-11

## Context
Spike S2 showed two things:
- Discarding is the only way to free a tab's memory: it frees 95–99%, while freezing keeps 97–104%.
- Our discard (close the browser, recreate it later) loses everything typed into forms. The page is never told it was discarded (`document.wasDiscarded` stays `false`), so it cannot save its own state.

ADR 0004 promised that suspended tabs never lose the user's work. That promise needs a snapshot taken by the browser.

## Decision
- **Snapshot on discard.** `Command::Discard` makes the engine run a snapshot script in the page over CDP (`Runtime.evaluate`, `returnByValue`), then close the browser only once the result is back.
- **Never drop unsaved work.** If the script fails, times out (2 s), returns invalid data or exceeds 8 MiB, the discard is called off:
  - the page is resumed and kept, and the engine reports `DiscardAborted`;
  - the core sets the tab back to Hidden and protects it (`unsaved_form`) until the user returns to it.
- **What is captured:** fields whose value differs from the page's default, checkbox and radio state, select choices, and the scroll position.
- **What is never captured:**
  - password, hidden and file inputs;
  - fields marked `autocomplete` as card data, one-time codes or passwords;
  - values that pass a card-number check (13–19 digits, Luhn-valid).
- **Restore.** Activating a discarded tab sends `CreateView`, then `Restore`. When the main frame loads at the snapshot's URL, a restore script sets each field through the element's native setter (so frameworks see it) and fires `input` and `change`. It retries for 5 s for forms rendered late, then scrolls. If the page loads at another URL, nothing is applied and the snapshot is kept for later.
- **Coming back during a discard.** If the user reopens the tab before the snapshot arrives, the discard is cancelled and the still-loaded page is shown, with no reload.
- **Privacy.**
  - Snapshots live in memory only, on the `Tab` (`#[serde(skip)]`). They are not part of saved sessions until encrypted storage exists.
  - `PageSnapshot`'s `Debug` hides the data, and the CDP observer does not log replies the engine reads.
  - The data is parsed into typed structures and re-serialized before it is embedded in the restore script, so typed text cannot become script.

## Alternatives considered
- **Snapshot when the tab is frozen or hidden, not at discard.** This needs no wait when discarding. But the data would be stale if the page changes while hidden, it would cost work for the many tabs that are never discarded, and it would keep user data around longer. Rejected for now. S2 also showed that `Runtime.evaluate` still answers on a frozen page, so discard-time capture works for frozen tabs.
- **Run the script in an isolated world.** The page could not then intercept the script. This needs `Page.createIsolatedWorld` once per navigation and a second round trip, and the gain is small: a hostile page can only corrupt its own saved state, which is size-capped, parsed strictly and applied only to that page. Planned, but not needed for correctness.
- **Chromium's own discard (`WebContents::Discard`) and session restore.** These would keep navigation history and form state natively. They are not exposed by CEF; they belong to patch P1 (ADR 0001).

## Consequences
- Discarding a tab now takes up to one tick longer: the view is parked until the snapshot arrives.
- Back/forward history is still lost on discard, until patch P1.
- Not covered yet:
  - `contenteditable` editors such as Google Docs and Notion; these still rely on `beforeunload` or their own autosave;
  - fields inside iframes;
  - in-memory JavaScript state.
- The scripts are tested in headless Chromium (Playwright) for:
  - skipping sensitive fields;
  - checkboxes, selects and multi-selects;
  - a React-style controlled input;
  - scroll;
  - a different URL (nothing applied);
  - a late-rendered field.
- The Rust side is unit-tested: strict parsing, size limits, literal escaping, and the core's abort and restore paths with the mock engine.
