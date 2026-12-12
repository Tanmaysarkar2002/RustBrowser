# ADR 0011: Downloads and permission prompts

**Status:** Accepted · **Date:** 2026-12-12

## Context
Ferro's tabs use CEF's Alloy style. Without handlers, Alloy cancels every download and refuses or ignores every permission request. So a download link did nothing, and a site asking for the camera got no answer. The Rust CEF binding adds one more trap: the default `can_download` returns 0, which refuses a download before `on_before_download` is ever called. CEF's C++ default allows it. Private windows (ADR 0010) need their own rules for both.

## Decision

### Downloads
- **Saved without asking, never opened.** A download goes straight to the user's downloads folder, as in Chrome's default. On Linux that is `XDG_DOWNLOAD_DIR` from the environment or `user-dirs.dirs`; otherwise it is `~/Downloads`. Ferro never opens a downloaded file. "Show in folder" opens the folder through the system file manager (`xdg-open`, `open -R` or `explorer /select,`).
- **Names are cleaned before use** (`downloads::sanitize_file_name`), whatever the server or Chromium suggests:
  - only the last path part is kept;
  - control characters, `<>:"|?*` and bidi override characters become `_`;
  - leading dots and spaces are removed, so a file cannot be hidden;
  - names reserved on Windows (`CON`, `NUL`, …) get a `_` prefix;
  - a name is capped at 200 bytes, keeping its extension.
- **Nothing is overwritten.** An existing name gets ` (1)`, ` (2)`, … before the extension. Ferro also skips names already handed out to running downloads and names with a `.crdownload` partial file.
- **No truncated files.** Cancelling deletes the partial file. Closing a window, or quitting Ferro, cancels that window's running downloads. Otherwise Chromium would leave a truncated file under the final name, which looks like a finished download.
- **Shown in the sidebar**, under the tabs, for as long as the window is open: name, progress (or "Done · size", "Cancelled", "Failed"), a cancel button while running, "Show in folder" when done, and "Clear" for the finished ones. The list is in memory only: nothing about downloads goes into the session file or history.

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
- **"Ask where to save each file".** Useful, but it needs a native save dialog in each platform's shell. It is left out for now.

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
  - unit tests for names, unique paths, download states and `user-dirs.dirs`;
  - unit tests for permission masks, prompt text and decisions;
  - `ui-tests/sidebar.js` checks the downloads panel;
  - `ui-tests/toolbar.js` checks the prompt and its delay.
- Not covered yet:
  - no Mark-of-the-Web or quarantine attribute on downloaded files;
  - no warning when quitting with downloads running (they are cancelled);
  - a crash during a download can still leave a truncated file;
  - Safe Browsing download checks need Google's servers, which this test environment blocks;
  - location needs a location provider, which Chromium may not have on Linux.
