Ferro is a desktop web browser written in Rust on top of Chromium (CEF). It puts background tabs to sleep to save memory, and keeps what you typed in them. It blocks ads and trackers, and keeps your history and bookmarks encrypted.

This is an early release: please break it, and [tell us what went wrong](https://github.com/Tanmaysarkar2002/RustBrowser/issues/new/choose).

## New in 0.1.3

- Google is the default search engine for new installs. You can change it in Settings, and a choice you already made is kept.
- On Windows, the title bar takes Ferro's light colours instead of turning black in dark mode.

## Fixed in 0.1.3

From the Windows test of 0.1.2:
- Text typed into a page is kept when a slept tab wakes, even on pages that rebuild their fields after loading (Wikipedia's search box, for one).
- Typing a site that has no HTTPS (info.cern.ch) now falls back to http://, and an http:// address typed in full loads instead of staying blank.
- After Ferro reopens maximized, Restore goes back to the window's earlier size.
- The lock stays put while the next page loads, instead of flashing a warning next to the old address.
- GitHub's icon shows clearly.

## Fixed in 0.1.2

From the Windows test of 0.1.1:
- Built-in pages (New tab, Downloads, History, Settings) sit on the page card, with no dark band at the top and left.
- Starting Ferro while it is already running brings its window forward, instead of opening a Chromium window.
- Sign-in popups ("Sign in with…") and other pop-up windows open in a small Ferro window that can talk back to the page that opened it. The window's title names the site.
- No padlock appears on a certificate error page.
- Typing a site that has no HTTPS (info.cern.ch, say) falls back to http://, marked not secure.
- "Sleep other tabs" now puts tabs fully to sleep, freeing their memory. Tabs playing audio stay awake, and tabs with unsaved typing are kept.
- "Reopen closed tab" is always in the menu, greyed out until you close a tab.
- Ferro remembers its window size and position, and whether it was maximized.
- More sites get their icon, and icons come back by themselves after Clear data.
- Closing the last tab opens a new tab page.

## Fixed in 0.1.1

From the first Windows test of 0.1.0:
- The window can be maximized, minimized, resized and snapped.
- Links and buttons that open a new window now open a normal tab with an address bar, instead of a bare window.
- When a page fails to load, the address bar shows the address that failed, and no lock appears over an error page or a certificate problem.
- Redirects and failed pages no longer fill your history and "Most visited".
- Fullscreen video fills the screen, and Esc leaves it.
- Keys typed right after Ctrl+T are no longer lost.
- Built-in pages (New tab, Downloads, History, Settings) no longer have a dark band on Windows.
- Chromium's own download bubble and "Restore pages?" message no longer appear.

## Install

**Windows 10 or 11 (64-bit):** download `ferro-…-windows-x64-setup.exe` and run it.
- The installer isn't signed yet, so Windows SmartScreen may say "Windows protected your PC". Choose **More info**, then **Run anyway**.

**Ubuntu, Debian and their relatives (64-bit):** download `ferro_…_amd64.deb`, then:

```sh
sudo apt install ./ferro_*_amd64.deb
```

Ferro then appears in your applications, or run `ferro` from a terminal.

**Other Linux distributions:** download `ferro-…-linux-x64.tar.gz`, extract it, and follow `INSTALL.txt` inside.

`SHA256SUMS.txt` lists each file's checksum.

## Known limits

- No extensions, no sync, and no macOS version yet.
- Ferro can't be made the default browser yet.
- History and bookmarks are saved only when the system keychain is available (Credential Manager on Windows, GNOME Keyring or KWallet on Linux). Without one, they last until Ferro closes.
- Updates aren't automatic: download each new release yourself.

## Licence

Ferro is available under either the MIT or the Apache-2.0 licence, at your choice. Chromium and CEF are under their own licences, listed in `CREDITS-chromium.html` in the install folder.
