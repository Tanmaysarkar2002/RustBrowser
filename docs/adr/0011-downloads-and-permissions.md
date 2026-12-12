# ADR 0011: Downloads and permission prompts

**Status:** Accepted · **Date:** 2026-12-12

## Context
Ferro's tabs use CEF's Alloy style. Without handlers, Alloy cancels every download and refuses or ignores every permission request. So a download link did nothing, and a site asking for the camera got no answer. The Rust CEF binding adds one more trap: the default `can_download` returns 0, which refuses a download before `on_before_download` is ever called. CEF's C++ default allows it. Private windows (ADR 0010) need their own rules for both.

## Decision

### Downloads
- **Saved without asking by default, never opened.** A download goes straight to the user's downloads folder, as in Chrome's default. On Linux that is `XDG_DOWNLOAD_DIR` from the environment or `user-dirs.dirs`; otherwise it is `~/Downloads`. Ferro never opens a downloaded file. "Show in folder" opens the folder through the system file manager (`xdg-open`, `open -R` or `explorer /select,`).
- **"Ask where to save each file"**, a checkbox on the downloads page, shows Chromium's own save dialog (GTK on Linux), proposing the cleaned, free name. The dialog starts in the downloads folder, or in the folder last picked, which Chromium remembers. Ferro sets the folder through Chromium's preferences (`download.default_directory`, `savefile.default_directory`, `selectfile.last_directory`), written before Chromium starts. Where the user saves is final, so this file has no partial name of Ferro's. The setting is kept in `settings.json` next to the session.
- **Names are cleaned before use** (`downloads::sanitize_file_name`), whatever the server or Chromium suggests:
  - only the last path part is kept;
  - control characters, `<>:"|?*` and bidi override characters become `_`;
  - leading dots and spaces are removed, so a file cannot be hidden;
  - names reserved on Windows (`CON`, `NUL`, …) get a `_` prefix;
  - a name is capped at 200 bytes, keeping its extension.
- **Nothing is overwritten.** An existing name gets ` (1)`, ` (2)`, … before the extension. Ferro also skips names already handed out to running downloads and names with a `.crdownload` partial file.
- **No truncated files.** A download is written as `name.crdownload` and renamed when complete, to the next free name if something took the name meanwhile. Chromium itself writes straight to the final name, so a crash would have left a truncated file that looks finished. Cancelling deletes the partial file.
- **Marked as from the internet.** A finished file gets the system's mark, so the system warns before it is run: `Zone.Identifier` with zone 3 on Windows (SmartScreen, Office's Protected View), `com.apple.quarantine` on macOS (Gatekeeper). The mark names no site or address, only that Ferro downloaded the file. Linux has no such convention, and Chromium writes no source-address attributes there either (checked).
- **Asked before closing.** Closing a window with downloads running replaces the address field with "2 downloads are still running. Closing the window cancels them.", with "Keep window open" and "Close and cancel". As with permission prompts, the buttons wait 600 ms. The warning goes away if the downloads finish meanwhile.
- **Pause, resume, retry.** A running download can be paused and resumed. A failed one is resumed where Chromium can (the server must support ranges). Otherwise, and for downloads of an earlier run, "Download again" fetches the address again through a tab of the same window, so a private window uses its own profile. The entry that did not finish is replaced, and its partial file deleted. Only `http` and `https` addresses are fetched again.

### Where downloads show
- **The toolbar button** appears once there is a download. While downloads run, a ring around it shows how far they are, and its label says how many. A dot marks a download that finished since the page was last opened.
- **The downloads page** (the button, Ctrl+J, or "Show downloads" in the command bar) covers the tab content. It lists every download, newest first, grouped by day: type, name, site, size or progress, and time. A finished file that is no longer on disk shows as "File deleted". Each row has the actions that apply: pause or resume and cancel while running, "Show in folder" when done, "Download again" when it did not finish, and "Remove from list". The page has a search field (name or site) and "Clear all" for finished downloads, and Esc closes it. Like the other UI pages, it renders names as text.
- **The sidebar** keeps a short list of this run's downloads, with the same actions, above the memory panel. "Clear" empties it without touching the history.

### Download history
- **Saved encrypted.** The main window's history is saved in `downloads.bin` next to the session, sealed with the key and cipher of ADR 0009 under its own purpose. It is written when a download starts, finishes or is removed, not on each progress update. File names and addresses never appear in the file in clear text, or in logs. Without a key (no keychain, or `--no-page-state`), the history stays in memory for the run. A file that cannot be decrypted is left alone, and nothing is saved over it.
- **Interrupted, not lost.** A download that was running when Ferro stopped (quit or crash) comes back as "Interrupted when Ferro closed", with "Download again". Removing it deletes its partial file.
- **Bounded.** The newest 2,000 entries are kept.
- **Private windows** keep their own list in memory. It is never written, and goes when the window closes. The files stay.

### Permissions
- **Asked in the toolbar.** A request from the active tab replaces the address field with "*site* wants to use your camera and microphone", with Block and Allow buttons. A background tab's request waits until that tab is shown. The buttons stay disabled for 600 ms after a new prompt appears, so a click or key press already in progress cannot answer it.
- **Prompted:** camera, microphone, location, clipboard, MIDI system-exclusive messages, window management, local fonts, idle detection, storage access, multiple automatic downloads, motion sensors, pointer lock and keyboard lock.
- **Refused without asking:**
  - notifications, because Ferro has nowhere to show them yet;
  - screen and tab capture (`getDisplayMedia`), because Ferro has no picker that shows which screen or window will be shared;
  - any permission type Ferro does not know, so a new Chromium permission is never granted by accident.
- **Remembered per window, in memory.** An answer applies to the site's origin and the permission types it covered, Allow or Block alike, until the window closes. Other requests that the answer settles are answered at once. "Forget permissions for this site" in the command bar asks again. Nothing is written to disk, so a restart asks again. A private window has its own decisions, so the main window's answers never carry into it.
- **Settled when they can no longer be shown.** A prompt is refused when its tab or window closes, and removed when Chromium dismisses it (for example after a navigation).

## Alternatives considered
- **Chrome-style UI from CEF's Chrome runtime style**, which brings Chrome's own download shelf and permission bubbles. Ferro's tabs use Alloy style, and Chrome style would bring the rest of Chrome's UI with it, inside Ferro's own.
- **Saved permission decisions.** This saves a click on sites used every day, but it needs a settings page to review and revoke them. It is left until there is one. Asking again after a restart is the safer default.
- **Ferro's own save dialog**, drawn in a UI page. It would look like the rest of Ferro, but a file picker is a large piece of UI that the system's dialog already does well, with the user's bookmarks and folders. Chromium's dialog is used instead.
- **The download history in the session file.** One file fewer, but the session is written every few seconds while tabs change, and downloads are not part of what is restored. A file of its own is written only when a download starts or ends.
- **Opening a finished file from the page.** Every browser offers it, but the file comes from the internet, and on Linux there is no system check before a file runs. "Show in folder" leaves that step to the user and their file manager.

## Consequences
- Verified live in Ferro against the corpus pages `downloads.html` and `permissions.html`:
  - three downloads of `report.pdf` left the existing file alone and were saved as `report (1).pdf` and `report (2).pdf`;
  - a server-suggested `../../.bashrc` was saved inside the downloads folder as `_.._.bashrc`;
  - a 20 MB download showed its progress; cancelling it, and separately quitting during it, left no file behind;
  - with Chromium's fake camera and microphone, Allow gave the page a stream and Block made `getUserMedia` fail with `NotAllowedError`;
  - after Allow, a reload got the camera without asking again;
  - notifications came back `denied` and `getDisplayMedia` failed, both without a prompt;
  - a download in a private window was listed only in that window.
- Tests:
  - unit tests for names, unique paths, partial files and their final name, download states and `user-dirs.dirs`;
  - unit tests for the history (ids, limit, encryption, interrupted downloads) and for joining it to live downloads;
  - unit tests for permission masks, prompt text and decisions, and for the save-folder preferences;
  - `ui-tests/sidebar.js` checks the downloads panel;
  - `ui-tests/toolbar.js` checks the permission prompt, the downloads button and the close warning;
  - `ui-tests/downloads.js` checks the downloads page.
- Also verified live:
  - a download in progress exists only as `name.crdownload`, and is renamed when complete;
  - the history file holds no file name or address in clear text;
  - after a restart (and the test harness killing Ferro mid-download), the download came back as interrupted; "Download again" fetched it and deleted the old partial file;
  - pause and resume; "Keep window open" kept it, and "Close and cancel" closed the window and deleted the partial file;
  - with "Ask where to save", the GTK dialog opened in the downloads folder with a free name, and the file was saved where chosen;
  - a private window's download showed only on its own page, and the history file did not change.
- Not covered yet:
  - the Windows and macOS marks are type-checked here but not run: Ferro's shell runs on Linux only so far;
  - Safe Browsing download checks need Google's servers, which this test environment blocks;
  - location needs a location provider, which Chromium does not have on Linux without one of Google's network services.
