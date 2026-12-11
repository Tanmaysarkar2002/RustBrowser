# ADR 0005: Page snapshots before discard

**Status:** Accepted · **Date:** 2026-12-11

## Context
Spike S2 showed two things:
- Discarding is the only way to free a tab's memory: it frees 95–99%, while freezing keeps 97–104%.
- Our discard (close the browser, recreate it later) loses everything typed into forms. The page is never told it was discarded (`document.wasDiscarded` stays `false`), so it cannot save its own state.

ADR 0004 promised that suspended tabs never lose the user's work. That promise needs a snapshot taken by the browser.

## Decision
- **Snapshot on discard.** `Command::Discard` makes the engine run a snapshot script in the page over CDP, then close the browser only once the result is back. The script runs in an isolated world named `ferro-forms`, which takes three calls: `Page.getFrameTree` (main frame id), `Page.createIsolatedWorld` (returns the same world each time for that name), then `Runtime.evaluate` with its `contextId` and `returnByValue`. All three must finish within the 2 s limit.
- **Never drop unsaved work.** If the script fails, times out (2 s), returns invalid data or exceeds 8 MiB, the discard is called off:
  - the page is resumed and kept, and the engine reports `DiscardAborted`;
  - the core sets the tab back to Hidden and protects it (`unsaved_form`) until the user returns to it.
- **What is captured:**
  - fields whose value differs from the page's default, checkbox and radio state, select choices, and the scroll position;
  - rich-text editors (`contenteditable`) the user typed into, as HTML. An editor has no default value, so a watcher remembers which editors got `input` events. The engine installs it in every tab when its view is created (`Page.enable`, then `Page.addScriptToEvaluateOnNewDocument` with `worldName`, which Chromium only runs once the Page domain is enabled);
  - fields and editors in same-origin iframes, to a depth of 4. Each field records the path of its iframes.
- **What is never captured:**
  - password, hidden and file inputs;
  - fields marked `autocomplete` as card data, one-time codes or passwords;
  - values that pass a card-number check (13–19 digits, Luhn-valid), editors included;
  - anything in a cross-origin iframe, which cannot be read from the top frame.
- **Restore.** Activating a discarded tab sends `CreateView`, then `Restore`. When the main frame loads at the snapshot's URL, a restore script sets each field through the element's native setter (so frameworks see it) and fires `input` and `change`. Editor HTML first goes through an allowlist sanitizer: text structure and links only, with no attributes except an `http`, `https` or `mailto` href, and no scripts, images, SVG or frames. It is then inserted with `execCommand('insertHTML')`, so editors that watch the DOM keep up; focus goes back to where it was. It retries for 5 s for forms rendered late, then scrolls. If the page loads at another URL, nothing is applied and the snapshot is kept for later.
- **Coming back during a discard.** If the user reopens the tab before the snapshot arrives, the discard is cancelled and the still-loaded page is shown, with no reload.
- **Privacy.**
  - Snapshots live in memory only, on the `Tab` (`#[serde(skip)]`). They are not part of saved sessions until encrypted storage exists.
  - `PageSnapshot`'s `Debug` hides the data, and the CDP observer does not log replies the engine reads.
  - The data is parsed into typed structures and re-serialized before it is embedded in the restore script, so typed text cannot become script.

## Alternatives considered
- **Snapshot when the tab is frozen or hidden, not at discard.** This needs no wait when discarding. But the data would be stale if the page changes while hidden, it would cost work for the many tabs that are never discarded, and it would keep user data around longer. Rejected for now. S2 also showed that `Runtime.evaluate` still answers on a frozen page, so discard-time capture works for frozen tabs.
- **Run the script in the page's own world.** This was the first version: one CDP call and no setup. The editor watcher changed the balance. A watcher in the page's world is a global, plus a listener the page can find, so any site could detect Ferro from it. In an isolated world the page sees neither, and it can no longer change what the snapshot returns. The restore still runs in the page's world, because frameworks must see the change. It runs only when a discarded tab comes back.
- **Chromium's own discard (`WebContents::Discard`) and session restore.** These would keep navigation history and form state natively. They are not exposed by CEF; they belong to patch P1 (ADR 0001).

## Consequences
- Discarding a tab now takes up to one tick longer: the view is parked until the snapshot arrives.
- Back/forward history is kept by the engine as URLs around the page (ADR 0008), until patch P1 restores real entries.
- Not covered yet:
  - cross-origin iframes (embedded forms from another site);
  - editors that draw text themselves instead of using `contenteditable` (Google Docs uses a canvas), and editors in iframes built with `document.write` (no new document for the watcher);
  - formatting beyond the allowlist: classes, styles and editor-specific attributes are dropped, so a heavily structured editor (Notion blocks, say) gets its text back in simpler markup;
  - in-memory JavaScript state.
- The scripts are tested in headless Chromium (Playwright) for:
  - skipping sensitive fields;
  - checkboxes, selects and multi-selects;
  - a React-style controlled input;
  - scroll;
  - a different URL (nothing applied);
  - a late-rendered field.
- `apps/ferro/ui-tests/snapshot.js` drives the engine's exact CDP sequence in headless Chromium, reading the scripts from the Rust source. It checks that the page cannot see the watcher, editor capture (and that untouched editors are skipped), same-origin frame fields and editors, the cross-origin skip, restore without stealing focus, and the sanitizer against hostile markup (13 checks).
- Verified live in Ferro: an editor and the fields of a same-origin frame came back after a real discard; the cross-origin frame's text did not, as designed.
- The Rust side is unit-tested: strict parsing, size limits, literal escaping, and the core's abort and restore paths with the mock engine.
