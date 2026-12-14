# Sample every process of a browser once a second (PSS from smaps_rollup, CPU from /proc stat).
# Usage: monitor.py OUT.csv SECONDS [ferro|chrome|firefox]
# Samples every process of that browser (browser, renderers, GPU, utilities) once a second.
# Writes CSV: t, wall-clock time, type, pid count, rss MiB, pss MiB, cpu % (of one core) per type, plus TOTAL.
import os, sys, time
out = open(sys.argv[1], 'w'); dur = float(sys.argv[2]); MATCH = (sys.argv[3] if len(sys.argv) > 3 else 'ferro').encode()
HZ = os.sysconf('SC_CLK_TCK'); prev = {}
def procs():
    for p in os.listdir('/proc'):
        if not p.isdigit(): continue
        try:
            # Chrome's children rewrite argv into one space-separated string.
            cmd = b' '.join(open(f'/proc/{p}/cmdline','rb').read().split(b'\0')).split()
            if not cmd or not cmd[0].endswith(MATCH): continue
            typ = next((a.split(b'=')[1].decode() for a in cmd if a.startswith(b'--type=')), 'browser')
            if b'-contentproc' in cmd:  # Firefox's children: the type is the last argument
                typ = cmd[-1].decode()
            if typ == 'utility':
                sub = next((a.split(b'=')[1].decode() for a in cmd if a.startswith(b'--utility-sub-type=')), '')
                typ = 'utility:' + sub.split('.')[-1]
            st = open(f'/proc/{p}/stat').read().rsplit(')',1)[1].split()
            ticks = int(st[11]) + int(st[12])
            roll = {l.split(':')[0]: int(l.split()[1]) for l in open(f'/proc/{p}/smaps_rollup') if l.split(':')[0] in ('Rss','Pss')}
            yield int(p), typ, ticks, roll.get('Rss',0)/1024, roll.get('Pss',0)/1024
        except Exception: pass
t0 = time.time(); out.write('t,wall,type,n,rss,pss,cpu\n')
while time.time() - t0 < dur:
    now = time.time(); agg = {}
    for pid, typ, ticks, rss, pss in procs():
        dt = now - prev[pid][1] if pid in prev else None
        cpu = (ticks - prev[pid][0]) / HZ / dt * 100 if dt else 0
        prev[pid] = (ticks, now)
        for k in (typ, 'TOTAL'):
            a = agg.setdefault(k, [0,0,0,0]); a[0]+=1; a[1]+=rss; a[2]+=pss; a[3]+=cpu
    for k,(n,r,p,c) in agg.items(): out.write(f'{now-t0:.1f},{now:.1f},{k},{n},{r:.0f},{p:.0f},{c:.1f}\n')
    out.flush(); time.sleep(1)
