# ADR 0012: Browsing history and bookmarks

**Status:** Accepted · **Date:** 2026-12-12

## Context
Ferro had no record of the pages a user visited and no way to keep a page for later. Every browser has both, and the command bar (Ctrl+K) is far more useful when it can find pages that are no longer open.

Chromium keeps a history of its own. Its Chrome runtime writes every visited address to plaintext SQLite files in the profile:
- `Default/History`;
- `Top Sites`, derived from `History`;
- `Network Action Predictor`, which holds typed addresses.

A check of a profile used for testing found 28 visited sites in these files. A later check found a fourth file: the segmentation platform's URL-keyed metrics (`segmentation_platform/ukm_db`), with 46 addresses. They included GitHub and GitLab pages, `127.0.0.1` pages and Ferro's own UI pages.

This contradicts ADR 0009, under which browsing data reaches the disk only encrypted. Ferro uses none of these files.

## Decision

### What is recorded
- **Every web address a tab of a normal window shows**, as the engine reports it (`PageChange::Visit`), and the title it reports for that address (`PageChange::Title`).
  - Only `http` and `https` addresses up to 2,048 bytes are recorded. `data:`, `file:`, `about:` and Ferro's own pages are not.
  - A reload, or loading a tab that was asleep, counts as another visit.
- **One entry per address**, holding the title, the last visit time and a visit count. Titles are cleaned: control characters are removed, a title equal to the address is dropped, and the length is capped at 300 characters.
- **Bounded.**
  - Entries are kept for 90 days.
  - At most 20,000 are kept. Pruning runs in batches, once 2,500 entries are over the limit, so a visit does not normally pay for it.
  - The newest entries are kept.
- **Private windows record nothing.** Their pages never reach the history, and their library page shows no history. Bookmarks are a deliberate act, so they can be made from a private window, as in other browsers.
- **Scenario runs** (`--scenario`) record nothing.

### Bookmarks
- **A flat list, newest first, one per address**, holding the address, a title and the date added. Bookmarking an address that is already bookmarked keeps the existing bookmark.
- Only web pages can be bookmarked, with addresses up to 8 KB, and at most 10,000 bookmarks.
- **Folders, import and sync are left out** until someone needs them. A rename is the only edit.

### Where they show
- **The star in the address field** (or Ctrl+D) bookmarks the page, or removes its bookmark. It is filled when the page is bookmarked, and hidden for pages that cannot be bookmarked.
- **The library page**, opened with Ctrl+H (History) or Ctrl+Shift+O (Bookmarks), or from the command bar.
  - It covers the tab content, like the downloads page. Its two views share one search field.
  - The history view is grouped by day. Each row has the title, the address, the time and the visit count, plus × to remove the entry. "Clear history" asks for confirmation first.
  - The newest 300 entries show. A search finds older ones.
  - Bookmarks can be renamed in place (Enter saves, Esc cancels) and deleted.
  - Clicking a row opens the page in a new tab. Only web addresses are opened.
  - Esc clears the search first, then closes the page.
  - Titles and addresses are rendered as text.
- **The command bar** adds up to three bookmarks and four history entries matching what was typed.
  - An open tab for the same page wins over the bookmark or history entry, and duplicates are dropped.
  - "Show history", "Show bookmarks" and "Bookmark this page" / "Remove bookmark" are commands there too.
  - An entry is opened only if the shell offered it for that query and it is a web address.

### Search and ranking
`rb_session::search` is shared by the library page and the command bar.
- **Every word of the query must match** the title or the address, ignoring ASCII case (`find_ci`, with no allocation per entry).
- **Per word, a match scores:**
  - 3 at the start of the site (after the scheme and `www.`);
  - 2 at the start of a word in the title;
  - 1 anywhere else.
- **The command bar ranks history** by `score × 10 + min(visits, 10) + recency`, where recency is 8 for the last day, 4 for the last week, 2 for the last month, and 0 otherwise.
- **Only the best entries are sorted** (`top_k`: `select_nth_unstable_by`, then a sort of the head). The library page lists the newest matches.

### Storage
- **Saved encrypted, next to the session.** The history and the bookmarks are saved in `history.bin` and `bookmarks.bin`. Each is sealed with the key and cipher of ADR 0009, under its own purpose (`ferro-history-v1`, `ferro-bookmarks-v1`), through one helper shared with the download history (`rb_session::sealed`).
  - Files are replaced atomically. Plaintext buffers are zeroed after use.
  - A file over 64 MiB is refused before it is read.
- **When files are written.**
  - **Bookmarks** are written as soon as they change.
  - **History**:
    - written at most every 30 s while it changes, and when a window closes;
    - removing an entry or clearing the history writes at once, so the entry is gone from disk too.
- **One library per process**, shared by every window.
- **Without a key** (no keychain, `--no-page-state` or `--no-session`), both stay in memory for the run.
- **An unreadable file** (another key, or damaged) is left alone, and nothing is saved over it this run.
- **No logging.** Addresses and titles never appear in logs: the `Debug` output of entries, bookmarks and command-bar pages omits them.

### Site icons
- **What.** Each site's icon (favicon) replaces its letter tile in the sidebar, the command bar, the new-tab page and the history and bookmarks page. The letter tile stays where there is no icon.
- **Fetched on demand.** When a page declares an icon (CEF's `OnFaviconURLChange`), the window fetches it only if the site has none, or one older than 7 days. Each site is tried at most once per window and run. The fetch goes through the page's browser (`DownloadImage`), so it uses the same network context and shields as the page. Icons are fetched at 32 px (16 px at 2×), as PNG.
- **Stored like the history.** The icons a profile keeps say which sites were visited, so they are saved encrypted in `icons.bin` (purpose `ferro-icons-v1`), together with the history. They are keyed by host without `www.`.
  - Only PNGs of up to 16 KB are kept, and at most 1,000 sites; the least recently fetched go first.
  - Clearing the history removes every icon; removing a site from the new-tab page removes its icon.
- **Private windows** use the saved icons, but keep the ones they fetch in memory, for the window's life.
- **To the pages.** A page asks for the icons of the sites it shows, once each (`{cmd: "icons"}`). The shell sends those it has, and the rest when they arrive (`rb.icons`). Icons stay out of the page state, which is sent often. A shared script (`ui/site.js`) draws the tiles for all four pages.
- **Chromium's own icon store.** CEF does not keep Chromium's `Favicons` database; none is written to the profile.

### Chromium's own records
- **The history preference.** `history.saving_disabled` is set in the profile's preferences before Chromium starts (`profile_prefs`), so Chromium keeps no history of its own.
- **Segmentation platform.** Its features are turned off (`SegmentationPlatform`, `SegmentationPlatformFeature` and `SegmentationPlatformUkmEngine`). A feature name Chromium does not know is ignored, so both spellings Chromium has used are listed.
- **Deleted at every start**, with their journals, before Chromium opens them: `Default/History`, `Default/Top Sites`, `Default/Network Action Predictor` and `segmentation_platform/ukm_db`. This also removes what older builds of Ferro left behind.

## Alternatives considered
- **Chromium's history service.** It is mature, and it brings full-text search and visit graphs. But it writes plaintext SQLite, which ADR 0009 rules out. Its API is not exposed through CEF in any case.
- **SQLite with an encrypting extension (SQLCipher).** This would allow incremental writes and indexed queries. It adds a C dependency with its own key handling. At 20,000 entries, a linear scan with a fast case-folding search takes about 2 ms, and the whole file is about 2–3 MB, so a database would add little.
- **An index for bookmark lookups.** The star asks whether the active page is bookmarked on every refresh, once a second per window. A scan of a full list of 10,000 bookmarks takes about 6 µs, so an index would be more state to keep in step for no visible gain.
- **Fuzzy matching (letters in order) for history**, as the command bar does for tabs and commands. Over 20,000 entries it surfaces many weak matches. Whole-word matching with prefix bonuses returns fewer, better results, and is cheaper.
- **Recording every visit rather than one entry per address.** That would allow a full timeline, but storage would grow with browsing time rather than with the number of distinct pages. The day grouping uses the last visit.

## Consequences
- **Measured** in release builds, criterion, `cargo bench -p rb-session --bench session`:

  | Operation | Time |
  |---|---|
  | Command-bar suggestion over 20,000 entries | 1.8–2.3 ms |
  | Newest 300 for the library page | 0.55–0.73 ms |
  | Newest 300 matching a search | 1.7 ms |
  | Recording a visit to a known address | about 50 ns |
  | Bookmark search over 10,000 bookmarks | 0.84 ms |
  | Bookmark lookup over 10,000 bookmarks | 6 µs |

- **Verified live**, with the keychain unlocked:
  - Pages visited, the star and bookmark, Ctrl+H, Ctrl+Shift+O and the command bar all worked.
  - After a restart, the history and the bookmark came back.
  - A page visited in a private window showed in no history, and its address was found nowhere in the profile or session folders.
  - The address of a normal window's page was found only in the session's tab list, which was already the case (ADR 0006), and not in `history.bin`, `bookmarks.bin` or any Chromium file.
  - The six old Chromium history files, and then the segmentation database, were removed at start and not recreated.
- **Tab back/forward lists are separate.** They are kept in the session (ADR 0008), so clearing the history does not empty them. A settings page for clearing browsing data is the place to clear both.
- **Saved bookmarks are bound to the key.** A keychain reset makes them unreadable, the same as page state. An export is the remedy, once there is one.
- **The whole history file is rewritten on each save.** At 30 s intervals and at most a few MB, this is cheap. If the history ever has to grow much larger, an append log would be the next step.
