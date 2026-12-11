# Ferro vs Chrome comparison

Scripts behind [docs/benchmarks/ferro-vs-chrome.md](../../docs/benchmarks/ferro-vs-chrome.md).

- `monitor.py OUT.csv SECONDS ferro|chrome`: samples every process of one browser (PSS, CPU) each second.
- `chrome-run.js MARKS SHOTS`: drives a Chrome started with `--remote-debugging-port=9333 --load-extension=ext`. It opens the tabs, types, discards with `chrome.tabs.discard`, then reads back what survived.
- `ext/`: minimal extension that gives the driver the `tabs` permission.
- `ferro-steps.txt`: the same session as input steps for Ferro (an xdotool driver on Xvfb), run with
  `--freeze-after=125 --discard-after=180 --keep-warm=0`.

The local pages come from `bench/corpus/serve.py` (port 8765).
