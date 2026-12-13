# Building and testing Ferro on Windows

Ferro runs on Windows with the Chromium sandbox on, through CEF's sandbox host (ADR 0013). This page sets up a Windows 10 or 11 machine (x64), builds Ferro, and lists what to check.

## One-time setup

1. **Visual Studio 2022 Build Tools** (or Visual Studio 2022), workload **Desktop development with C++**. Keep these components ticked:
   - MSVC v143;
   - a Windows 11 SDK;
   - C++ CMake tools for Windows, which brings CMake and Ninja.
2. **Rust**, from <https://rustup.rs>, with the default toolchain `stable-x86_64-pc-windows-msvc`.
3. **Git**, from <https://git-scm.com>.
4. **Disk space**: about 3 GB for CEF and the build.

Open **Developer PowerShell for VS 2022** from the Start menu. It puts MSVC, CMake and Ninja on `PATH`. Use it for every command below.

```powershell
git clone https://github.com/tanmaysarkar2002/rustbrowser.git
cd rustbrowser
git checkout claude/rust-browser-architecture-3pdxum
```

## Build and run

```powershell
.\scripts\bundle-windows.ps1          # debug build; ferro.exe keeps a console for logs
.\dist\ferro-windows\ferro.exe
```

`.\scripts\bundle-windows.ps1 -Release` makes a release build without a console.

- **The first build downloads CEF (about 180 MB)** and compiles its C++ wrapper, which takes several minutes. Later builds are incremental.
- **Always run `dist\ferro-windows\ferro.exe`.** `ferro.exe` in `target\` is not the browser. The bundle's `ferro.exe` is CEF's `bootstrap.exe`: it sets up the sandbox and loads `ferro.dll`.
- **The profile** is in `%LOCALAPPDATA%\Ferro\User Data`.
- **The encryption key** is in Windows Credential Manager, under "Ferro Browser".

The usual options work, for example:

```powershell
.\dist\ferro-windows\ferro.exe --urls=https://www.rust-lang.org/
```

## Tests

```powershell
cargo test                             # the core crates, no CEF (--workspace would add the CEF crates)
cargo test -p rb-metrics               # includes Windows memory and CPU sampling against real processes
cargo test -p ferro -p rb-engine-cef   # shell and engine logic (needs the CEF build)
```

The UI tests need Node.js and Playwright: `npm i -g playwright`, then `node apps\ferro\ui-tests\sidebar.js` and the other files in that folder.

## What to check

Tick each one, and note anything that looks different from Linux.

1. **It starts** with the sidebar, the toolbar and a page. In the console there are no errors about the sandbox; on the first run there's a `fetching filter lists` line, then `ad blocking rules loaded lists=2`.
   - The window, the taskbar and `ferro.exe` in Explorer show Ferro's logo (Fe on a glowing tile), not CEF's. Task Manager lists the process as **Ferro**.
2. **The sandbox is on.**
   - In Task Manager, open **Details**. Right-click a column header and add **Integrity level**, and **AppContainer** if offered.
   - Ferro's renderer processes (`ferro.exe` with `--type=renderer` in the **Command line** column) must show **Untrusted** or **Low**, never Medium.
3. **Memory:**
   - the meter at the bottom of the sidebar shows a number of MB and "x% of N GB system memory";
   - Ctrl+Shift+S puts other tabs to sleep.
4. **Shortcuts:**
   - Ctrl+T new tab, Ctrl+W close, Ctrl+Tab switch, Ctrl+L address bar;
   - Ctrl+K command bar, Ctrl+J downloads, Ctrl+H history, Ctrl+D bookmark, Ctrl+Shift+O bookmarks;
   - Ctrl+Shift+N private window, F12 DevTools.
   - Ctrl+F opens the find bar at the page's top right: typing highlights the matches and shows "1 of N"; Enter, F3 and Ctrl+G go to the next, with Shift the previous; Esc closes it.
   - Ctrl+= and Ctrl+- zoom (the toolbar shows "110%"; clicking it, or Ctrl+0, resets). Another tab on the same site has the same zoom.
   - Ctrl+W then Ctrl+Shift+T brings the tab back, and Back still works in it.
   - Ctrl+P opens the Windows print dialog; **Microsoft Print to PDF** saves the page.
   - DevTools opens in its own window with Ferro's icon. Open and close it with F12 a few times (and once with its X), then switch to another app and open a private window: no crash. Closing Ferro with DevTools open shuts down cleanly.
   - clicking or right-clicking the logo at the top of the sidebar opens a menu with the same commands; History in it opens the history page.
   - Ctrl+T opens the new-tab page with the cursor in its search box: typing an address or words and pressing Enter goes there; sites you visited show up under **Most visited**.
   - Ctrl+, opens Settings. Choosing another search engine changes where an address-bar search goes, and **Clear data** with Cookies ticked signs you out of sites (it must not crash).
   - Settings shows **Block ads and trackers** on, with the date the lists were updated. Open a news site: the shield in the toolbar counts blocked requests. Turn the switch off: the shield reads "off" and the site's ads load. Restart: the switch stays off.
5. **Restart:**
   - quit with tabs open, typing in a form field on one of them;
   - start again: the tabs, the typed text, the history and the bookmarks come back.
6. **Downloads:**
   - download any file: it lands in `Downloads`, named without overwriting;
   - `Get-Content <file> -Stream Zone.Identifier` shows `ZoneId=3`;
   - "Show in folder" opens Explorer with the file selected.
7. **Private window (Ctrl+Shift+N):**
   - nothing typed or visited there appears after a restart;
   - Ctrl+H shows "No history in a private window".
8. **Credential Manager → Windows Credentials** has a "Ferro Browser" entry.

## If something fails

Send the console output and a screenshot. Common causes:

| Symptom | Likely cause |
|---|---|
| `cmake` or `ninja` not found | Not in Developer PowerShell, or the CMake tools component is missing |
| Link errors about `LIBCMT` or `MSVCRT` | `.cargo\config.toml` (static C runtime) not picked up: build from the repository root |
| `ferro.exe` exits at once with no window | `ferro.dll` missing or built for another CEF: run the bundle script again |
