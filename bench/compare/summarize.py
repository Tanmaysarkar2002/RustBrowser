#!/usr/bin/env python3
"""Phase figures for benchmark runs, from run.sh's OUT.csv and OUT.marks.

usage: summarize.py OUT_PREFIX...   (e.g. results/chrome-1 results/chrome-2)

For each run, and then as the median over the runs given:
- started: the browser alone, the 5 s before the session starts;
- loading: from the first tab to the last (mean and peak memory, mean CPU);
- loaded:  30 s of idle once every tab has loaded, before Ferro's timed
  freezes start (its first tab freezes 125 s after it was hidden);
- discarded: idle after the background tabs were discarded.
Memory is the total PSS of all the browser's processes, in MB (10^6 bytes);
CPU is in percent of one core.
"""
import csv
import statistics as st
import sys


def load(prefix):
    marks = {}
    for line in open(prefix + '.marks'):
        name, t = line.split()
        marks.setdefault(name, float(t))
    rows = [r for r in csv.DictReader(open(prefix + '.csv')) if r['type'] == 'TOTAL']
    for r in rows:
        r['at'] = float(r['wall'])
    return marks, rows


MB = 1024 * 1024 / 1e6  # monitor.py writes MiB


def phase(rows, a, b):
    w = [r for r in rows if a <= r['at'] < b]
    if not w:
        return None
    pss = [float(r['pss']) * MB for r in w]
    return {
        'n': round(st.median(int(r['n']) for r in w)),
        'pss': st.median(pss),
        'mean': st.mean(pss),
        'peak': max(pss),
        'cpu': st.mean(float(r['cpu']) for r in w),
    }


def summarize(prefix):
    m, rows = load(prefix)
    return {
        'started': phase(rows, m['start'] - 5, m['start']),
        'loading': phase(rows, m['start'], m['loaded']),
        # Before Ferro's first timed freeze (125 s after a tab is hidden).
        'loaded': phase(rows, m['loaded'] + 5, m['loaded'] + 35),
        'discarded': phase(rows, m['discarded'], m['check']),
    }


def main(prefixes):
    runs = []
    for p in prefixes:
        s = summarize(p)
        runs.append(s)
        print(p)
        for k, v in s.items():
            if v:
                print(f"  {k:10} {v['n']:3} procs  median {v['pss']:7.0f} MB  mean {v['mean']:7.0f}"
                      f"  peak {v['peak']:7.0f}  cpu {v['cpu']:5.1f}%")
    if len(runs) > 1:
        print('median over', len(runs), 'runs (min-max)')
        for k in runs[0]:
            vals = [r[k] for r in runs if r[k]]
            for f in ('pss', 'peak', 'cpu', 'n'):
                xs = [v[f] for v in vals]
                print(f"  {k:10} {f:5} {st.median(xs):8.1f}  ({min(xs):.1f}-{max(xs):.1f})")


if __name__ == '__main__':
    main(sys.argv[1:])
