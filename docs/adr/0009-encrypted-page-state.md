# ADR 0009: Encrypted page state in the session

**Status:** Accepted · **Date:** 2026-12-11

## Context
Snapshots (ADR 0005) and saved back/forward history (ADR 0008) were kept only in memory. So everything typed into a discarded tab was lost when Ferro quit or crashed, which breaks ADR 0004's promise that a sleeping tab never loses work. Typing that text into a plain file would put drafts, messages and browsing history on disk in clear text. The feasibility study planned encryption at rest, with the key in the OS keychain.

## Decision
- **What is saved.** For each tab: its snapshot (edited fields, rich-text editors, scroll position) and its back/forward lists (at most 50 URLs each side). Together these are the tab's *page state*.
- **Where.** Inside `session.json`, as one encrypted blob (`page_state`, base64). The tab list and its page state are always written together by the same atomic replace (ADR 0006). A second file could fall out of step with the first after a crash.
- **Cipher.** XChaCha20-Poly1305 from RustCrypto (`rb-vault`):
  - each save uses a new random 192-bit nonce;
  - the authenticated header names the format version and the purpose (`ferro.session.page-state.v1`), so a blob made for anything else will not open;
  - tampering or the wrong key fails the whole blob. Nothing is ever partly decrypted.
- **Key.** 256 random bits, made on first run and kept in the OS keychain. One entry per session file, under the service "Ferro Browser":
  - macOS: Keychain;
  - Windows: Credential Manager;
  - Linux: the Secret Service (GNOME Keyring, KWallet), reached over D-Bus with pure-Rust `zbus`.

  The key is never written to a file. Keys and decrypted page state are wiped from memory when dropped. No `Debug` output shows typed text or URLs.
- **Matching on restore.** Entries point at tabs by position (workspace, tab) and carry the tab's URL. An entry is applied only if the restored tab sits at that position and shows that URL. Otherwise it is dropped, never applied to another tab. History URLs are filtered again on load (`http`, `https` and `file` only). A snapshot over 8 MiB is refused.
- **At quit.** Closing the window first snapshots every open tab, side by side, then saves and closes:
  - the snapshots use the discard code path without closing the page;
  - the wait is capped at 3 s, and measured at 65 ms for three tabs;
  - during the wait the tick runs every 20 ms instead of every second, because each snapshot needs three CDP round trips.

  If the quit is called off, the snapshots taken for it are dropped once the user returns to the tab.
- **Without a keychain.** If there is no keychain, it is locked, or access is refused, page state stays in memory only, as before, and the log says so. Any encrypted page state already in the file is written back unchanged, so a keychain that is locked today does not destroy yesterday's work.
- **Wrong key.** If the keychain was reset, the blob can never be opened. The tabs are restored without page state, and the blob is dropped at the next save.
- **Size.** Page state is capped at 24 MiB before encryption. Past that, the largest snapshots are left out; tabs and history are always saved.
- **Opting out.** `--no-page-state` keeps page state in memory only. `--no-session` turns off saving altogether.

## Alternatives considered
- **A separate encrypted file.** It would keep `session.json` small. But the two files can disagree after a crash, which needs generation numbers and fallbacks for each file. One file needs none of that, and the tab list is written only a few times a minute.
- **Encrypting the whole session.** The tab list (URLs and titles) would be encrypted too. But a locked or missing keychain would then lose the tabs as well. Today the tab list is protected the way Firefox and Chrome protect theirs, by file permissions (0600). Revisit when profiles get full encryption.
- **A key file next to the session, or a fixed key** (Chrome on Linux falls back to one when no keyring exists). A key stored beside the data protects only against copying one file, and it looks like encryption without being any. Without a keychain Ferro saves no page state instead.
- **Deleting page state after a fixed time.** The data is the user's unsaved work, and deleting it silently is the failure this ADR exists to prevent. It goes when the tab closes: the next save drops it, and the backup copy is replaced one save later.
- **Snapshotting live tabs periodically, for crashes.** A crash still loses text typed into tabs that were never discarded since the last quit. Periodic snapshots would cover that, at the cost of CDP work in every tab. This is left for later, once its cost is measured.

## Consequences
- Verified live in Ferro, with GNOME Keyring on a D-Bus session:
  - text typed into a rich-text editor just before quitting came back after a restart, along with a frame field, a form, and back/forward history (forward once, back twice past Chromium's entries);
  - `session.json` contained none of the typed words, nor the history URLs;
  - after a discard then `kill -9`, the form's new title survived;
  - with no keychain: a warning, nothing restored, the blob kept byte for byte;
  - with the keychain reset: a new key, a warning, and the tabs restored without page state.
- Tests:
  - `rb-vault`: round trip, nonce reuse, wrong key, wrong purpose, tampering at several offsets, truncation, hidden `Debug`;
  - `rb-session`: encrypted round trip (and that no plaintext reaches the JSON), position and URL matching, wrong key and bad encoding, the size cap, hidden `Debug`;
  - the engine's history module: lists from a session are filtered.
- Dependencies: `chacha20poly1305`, `zeroize`, `base64`, and `keyring` (with `zbus` on Linux, about 130 crates in total, all pure Rust).
- Not covered:
  - text typed into a live tab is lost in a crash (see above);
  - copies left behind by the filesystem (SSD wear levelling, backups of the profile) hold ciphertext only, but the tab list in them is readable;
  - there are no private windows yet. When they arrive, they must never reach the session.
- Page zoom: Chromium saves each site's zoom in the profile's plaintext `Preferences` (`partition.per_host_zoom_levels`), a list of sites visited. Ferro keeps zoom per site only while it runs and removes that entry before Chromium starts and again after it shuts down. Chromium may write the file while Ferro runs, so a crash can leave the list there until the next start.
