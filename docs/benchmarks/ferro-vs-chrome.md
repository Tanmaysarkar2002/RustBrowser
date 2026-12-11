# Benchmark: Ferro vs Chrome 158

**Date:** 2026-12-11 · **Engine:** both are Chromium 158 (Ferro on CEF 158, Chrome for Testing 158.0.8127.88) · **Scripts:** [`bench/compare/`](../../bench/compare/)

## Question
ADR 0004 and ADR 0005 claim that Ferro can discard background tabs without losing work, so it can free their memory sooner than other browsers. This run measures two things against Chrome on the same Chromium version:
- what memory and CPU each browser uses;
- what survives when background tabs are discarded.

## Method
The same session runs in each browser, one after the other, on the same machine. Each browser runs in its own Xvfb display at 1280×800, with no GPU, so Chromium draws in software.
1. Open 7 tabs one at a time, each visible for about 12 s:
   - `github.com/rust-lang/rust`;
   - a YouTube video page;
   - `gitlab.com/explore/projects`;
   - `tanmaysarkar.dev`;
   - the corpus `editor.html`: type into the rich-text editor, plus a text box and an editor inside a same-origin frame;
   - the corpus `form.html`: type a title and notes;
   - the corpus `article.html`, which stays in front.
2. Stay idle for 150 s.
3. Discard every background tab.
   - Chrome: `chrome.tabs.discard`, the call its Memory Saver uses, from a minimal extension.
   - Ferro: its own lifecycle, with timings shortened from the defaults (5 min to freeze, 60 min to discard, 2 tabs kept warm) to 125 s, 180 s and 0, so the discards land in the same window.
4. Stay idle, then reopen the editor and form tabs and check what is still there.

Chrome starts with its default flags. The driver attaches over DevTools; Playwright does not launch it. `bench/compare/monitor.py` samples every process of the browser once a second. Memory is PSS, which shares pages between processes fairly; RSS would count shared libraries once per process. CPU is in percent of one core.

## Results

| Phase | Chrome 158 | Ferro |
|---|---|---|
| Just started (Chrome: blank tab; Ferro: one article) | 16 processes, 537 MB | 9 processes, 377 MB |
| Loading the 7 tabs (average / peak) | 1,085 / 1,268 MB, CPU 24% | 829 / 987 MB, CPU 18% |
| All 7 loaded, idle | 24 processes, **1,233 MB**, CPU 3% | 16 processes, **856 MB**, CPU 3% |
| Background tabs discarded, idle | 22 processes, **1,136 MB**, CPU 0% | 9 processes, **428 MB**, CPU 1% |

What survived the discard (![screenshots](../screenshots/discard-survival-vs-chrome.png)):

| Typed into | Chrome 158 | Ferro |
|---|---|---|
| Form text field and textarea | ✅ kept | ✅ kept |
| Text box in a same-origin frame | ✅ kept | ✅ kept |
| Rich-text editor (`contenteditable`) | ❌ lost | ✅ kept |
| Rich-text editor in a same-origin frame | ❌ lost | ✅ kept |

Network: during the runs, Chrome tried to reach `dl.google.com`, `edgedl.me.gvt1.com` and `redirector.gvt1.com` (component updates); the sandbox's proxy refused them. Ferro made no such requests.

## Reading the numbers
- **Discarding frees memory in Ferro.** Discarding 6 tabs cut Ferro from 856 to 428 MB, and 7 processes exited. In Chrome, the same 6 discards freed about 90 MB, and only 2 of 15 renderer processes exited within the next 60 s. The causes were not traced to individual processes. Likely ones:
  - Chrome keeps same-site tabs in one process, so the corpus pages share a process with the active article;
  - service workers on GitHub, YouTube and GitLab keep their processes alive;
  - Chrome's own processes stay: its toolbar and omnibox popup are web pages, and it runs 2 built-in extensions plus the benchmark's.
- **Fixed cost.** Ferro starts about 160 MB lower, with no extensions and one renderer for all its UI. Part of the gap is Chrome's built-in extensions and its UI pages.
- **Typed text.** Chrome already restores plain form fields after a discard, from Chromium's saved page state. Ferro's extra is rich-text editors, which is where most long text is written today.

## Limits of this run
- One run per browser. Repeated A/B runs of Ferro alone varied by about ±5 MB at idle; loading phases vary more.
- No GPU, so CPU figures are higher than on a desktop.
- Ferro's lifecycle timings were shortened, and Chrome's discard was triggered rather than left to Memory Saver's own timing. The comparison covers the result of a discard, not when each browser would decide to discard.
- The network allowlist blocked YouTube's video servers (`*.googlevideo.com`), so the video never played in either browser.
- Ferro's Rust code was a debug build; CEF and Chrome are release builds. Ferro's own code is a small share of its memory.
