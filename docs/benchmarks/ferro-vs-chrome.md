# Benchmark: Ferro vs Chrome 158

**Date:** 2026-12-14 · **Engine:** both are Chromium 158 (Ferro on CEF 158, release build; Chrome for Testing 158.0.8127.88) · **Runs:** 3 per browser, alternating · **Scripts:** [`bench/compare/`](../../bench/compare/)

Firefox is not in this run yet: see [Firefox](#firefox).

## Question
ADR 0004 and ADR 0005 claim that Ferro can discard background tabs without losing work, so it can free their memory sooner than other browsers. This run measures, on the same Chromium version:
- what memory and CPU each browser uses, from start to every tab open;
- what memory each frees by discarding background tabs;
- what survives the discard.

## Method
`bench/compare/run.sh` runs the same session in one browser at a time, on the same machine, in an Xvfb display at 1280×800 with no GPU (Chromium draws in software). `monitor.py` samples every process of the browser once a second; `summarize.py` turns the samples into the figures below.

1. Start the browser and wait 15 s.
2. Open 7 tabs one at a time, each in front for about 12 s: `github.com/rust-lang/rust`, a YouTube video page, `gitlab.com/explore/projects`, `tanmaysarkar.dev`, then three local pages from `bench/corpus`:
   - `editor.html`: type into the rich-text editor, a text box in a same-origin frame, and a rich-text editor in that frame;
   - `form.html`: type a title and notes;
   - `article.html`, which stays in front.
   Chrome's driver opens a tab and goes to the address (Playwright over DevTools). Ferro is driven by keyboard and mouse, as a user would: Ctrl+T, the address, Enter.
3. Stay idle for 150 s, then discard every background tab:
   - Chrome: `chrome.tabs.discard`, the call its Memory Saver uses, from a minimal extension;
   - Ferro: its own lifecycle, with its timings shortened from the defaults (5 min to freeze, 60 min to discard, 2 tabs kept warm) to 125 s, 180 s and 0, so the discards land in the same window.
4. Stay idle 65 s, then bring back the editor and form tabs and read what is in them.

Phases, all from the same samples:
- **started**: the 5 s before the first tab opens;
- **loading**: from the first tab to the last;
- **all loaded**: 30 s of idle once the last tab has loaded, before Ferro's first timed freeze;
- **discarded**: 30 s of idle, 35 s after the discards.

Memory is the total PSS of all the browser's processes, in MB (10⁶ bytes); PSS splits shared pages fairly between processes, where RSS would count shared libraries once per process. CPU is in percent of one core. Each figure is the median of the 3 runs; the range is the lowest and highest run.

Chrome runs with its default settings plus what the driver needs: `--remote-debugging-port`, `--load-extension`, `--no-first-run`, `--no-default-browser-check`. Ferro runs with its defaults, which include ad and tracker blocking; Chrome has none.

## Results

| Phase | Chrome 158 | Ferro | Ferro vs Chrome |
|---|---|---|---|
| Started | 15 processes, 558 MB (555–558) | 9 processes, 407 MB (406–407) | −27% |
| Loading the 7 tabs, median / peak | 1,187 / 1,248 MB, CPU 27% | 966 / 1,097 MB, CPU 23% | −19% |
| All 7 loaded, idle | 22 processes, **1,205 MB** (1,153–1,285), CPU 4.4% | 17 processes, **906 MB** (857–941), CPU 2.3% | −25% |
| Background tabs discarded, idle | 21 processes, **1,045 MB** (1,040–1,158), CPU 0.2% | 9 processes, **456 MB** (452–459), CPU 0.7% | −56% |

Discarding six tabs freed **450 MB** in Ferro (906 → 456) and **160 MB** in Chrome (1,205 → 1,045). After the discard, Ferro is back within 50 MB of where it started; Chrome stays 490 MB above its start.

What survived the discard, the same in all 3 runs of each browser:

| Typed into | Chrome 158 | Ferro |
|---|---|---|
| Form text field and textarea | ✅ kept | ✅ kept |
| Text box in a same-origin frame | ✅ kept | ✅ kept |
| Rich-text editor (`contenteditable`) | ❌ lost | ✅ kept |
| Rich-text editor in a same-origin frame | ❌ lost | ✅ kept |

![Editor and form tabs after the discard, Chrome left and Ferro right](../screenshots/discard-survival-vs-chrome.png)

## Reading the numbers
- **Discarding frees memory in Ferro.** All its renderers for the discarded tabs exit: 17 processes become 9, the same count as at start. In Chrome, 22 processes become 21. The causes were not traced to individual processes; likely ones:
  - Chrome keeps same-site tabs in one process, so the corpus pages share a process with the article in front;
  - service workers on GitHub, YouTube and GitLab keep their processes alive;
  - Chrome's own processes stay: its toolbar and omnibox popup are web pages, and it runs built-in extensions plus the benchmark's.
- **Lower before any discard.** With every tab loaded, Ferro uses 25% less. Part is fixed cost (about 150 MB less at start: no built-in extensions, one renderer for all of Ferro's UI), part is ad blocking, which keeps ad and tracker scripts out of the pages.
- **Idle CPU.** With all tabs loaded, Ferro idles at about half of Chrome's CPU. After the discard, Chrome's is lower (0.2% vs 0.7%); Ferro's lifecycle tick and its memory sampling run each second.
- **Typed text.** Chrome restores plain form fields after a discard, from Chromium's saved page state. Ferro also keeps rich-text editors, which is where most long text is written today.

## Compared with the previous run (2026-12-11)
One run per browser, Ferro's Rust code in a debug build, and its tabs preloaded from the command line. Chrome's figures are close to today's (1,233 MB loaded, 1,136 MB discarded). Ferro's "all loaded" figure was taken over the 60 s before the discard mark, which by then already included Ferro's first timed discards (856 MB); today's window ends before them (906 MB). After the discard, 428 MB then and 456 MB now.

## Limits of this run
- 3 runs per browser on one machine. Startup and after-discard figures vary by a few MB between runs; the "all loaded" figure varies by about ±50 MB in both browsers.
- No GPU, so CPU figures are higher than on a desktop.
- Ferro's lifecycle timings were shortened, and Chrome's discard was triggered rather than left to Memory Saver's own timing. The comparison covers the result of a discard, not when each browser would decide to discard.
- The network allowlist blocked YouTube's video servers (`*.googlevideo.com`), so the video never played in either browser.
- Ferro blocks ads by default and Chrome does not; this run compares the two as they ship, not the engines alone.

## Firefox
`bench/compare/firefox-run.js` drives Firefox through the same session over WebDriver BiDi, with a small extension (`ext-firefox`) that calls `browser.tabs.discard`, what Firefox's own tab unloading does. It has not run yet: this environment cannot download Firefox from Mozilla. To run it, set `FIREFOX` (the `firefox` binary) and `FIREFOX_PROFILE` (a profile folder), install `puppeteer-core`, and run `run.sh firefox OUT`.

## Reproducing
```sh
python3 bench/corpus/serve.py --port 8765 &
export FERRO_DIR=target/release CHROME=/path/to/chrome CHROME_PROFILE=/path/to/profile
for i in 1 2 3; do
  bench/compare/run.sh chrome results/chrome-$i
  bench/compare/run.sh ferro results/ferro-$i
done
python3 bench/compare/summarize.py results/chrome-{1,2,3}
python3 bench/compare/summarize.py results/ferro-{1,2,3}
```
