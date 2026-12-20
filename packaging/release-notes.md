Ferro is a desktop web browser written in Rust on top of Chromium (CEF). It puts background tabs to sleep to save memory, and keeps what you typed in them. It blocks ads and trackers, and keeps your history and bookmarks encrypted.

This is an early release: please break it, and [tell us what went wrong](https://github.com/Tanmaysarkar2002/RustBrowser/issues/new/choose).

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
