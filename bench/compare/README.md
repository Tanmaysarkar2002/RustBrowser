# Browser comparison

Scripts behind [docs/benchmarks/ferro-vs-chrome.md](../../docs/benchmarks/ferro-vs-chrome.md).

- `run.sh ferro|chrome|firefox OUT`: one run of the session in one browser, on its own Xvfb display, sampled throughout. Writes `OUT.csv`, `OUT.marks` (phase times), logs and screenshots. Its header lists what it needs.
- `summarize.py OUT...`: the phase figures of each run, then the median over the runs.
- `monitor.py OUT.csv SECONDS BROWSER`: samples every process of one browser (PSS, CPU) each second.
- `session.js`: the session the Chrome and Firefox drivers share (pages, phase lengths, typing, reading back).
- `chrome-run.js`: drives Chrome over DevTools (Playwright); `ext/` gives it `chrome.tabs.discard`.
- `firefox-run.js`: drives Firefox over WebDriver BiDi (Puppeteer); `ext-firefox/` gives it `browser.tabs.discard`.
- `ferro-steps.txt`: the same session as keyboard and mouse input for Ferro, run with
  `--freeze-after=125 --discard-after=180 --keep-warm=0`.

The local pages come from `bench/corpus/serve.py` (port 8765).
