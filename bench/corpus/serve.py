#!/usr/bin/env python3
"""Local, deterministic test pages for the lifecycle (S2) and privacy (S3) spikes.

Every page reports page-lifecycle events (visibility, freeze, resume) and
how many 1-second timer ticks ran while it was hidden, by POSTing to /log.
The server appends one JSON object per line to the log file and prints
every request path, so tests can tell which requests were never sent
(blocked in the browser) from those that arrived.

Pages are synthetic stand-ins for kinds of real sites (light article,
DOM-heavy, JS-heap-heavy, garbage-heavy, image-heavy, busy timers, form,
rich-text editor with same- and cross-origin frames).
Real-site numbers need a machine with open web access.

usage: serve.py [--port 8765] [--log requests.jsonl]
"""
import argparse
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPORTER = """
<script>
(() => {
  const page = location.pathname;
  let ticks = 0, hiddenAt = null, ticksAtHide = 0;
  // Heartbeat while hidden: its gaps in the log show exactly when the page
  // was frozen (no timers run), independent of freeze/resume event delivery.
  setInterval(() => { ticks++; if (document.hidden && ticks % 2 === 0) send('heartbeat'); }, 1000);
  const send = (event, extra) => navigator.sendBeacon('/log',
      JSON.stringify(Object.assign({page, event, t: Date.now(), ticks}, extra || {})));
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') { hiddenAt = Date.now(); ticksAtHide = ticks; }
    send('visibility-' + document.visibilityState,
         hiddenAt && document.visibilityState === 'visible'
           ? {hiddenMs: Date.now() - hiddenAt, ticksWhileHidden: ticks - ticksAtHide} : {});
  });
  document.addEventListener('freeze', () => send('freeze'));
  document.addEventListener('resume', () => send('resume'));
  addEventListener('load', () => send('load', {wasDiscarded: !!document.wasDiscarded}));
})();
</script>
"""

def page(title, body, script=""):
    return f"""<!doctype html><html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>body{{font:16px/1.6 system-ui,sans-serif;max-width:720px;margin:40px auto;padding:0 20px;color:#222}}</style>
{REPORTER}</head><body><h1>{title}</h1>{body}<script>{script}</script></body></html>"""

LOREM = "<p>" + ("Ownership gives each value a single owner; borrowing lends access without moving it. " * 12) + "</p>"

PAGES = {
    "/": page("Corpus index", "<ul>" + "".join(
        f'<li><a href="{p}">{p}</a></li>' for p in
        ["/article.html", "/dom-heavy.html", "/js-heap.html", "/js-garbage.html",
         "/images.html", "/busy.html", "/form.html", "/editor.html", "/unload.html", "/storage.html", "/downloads.html", "/permissions.html", "/ads.html",
         "/webaudio.html", "/audio.html"]) + "</ul>"),
    "/article.html": page("Light article", LOREM * 40),
    "/dom-heavy.html": page("DOM-heavy page", "<div id=root></div>", """
const root = document.getElementById('root');
const frag = document.createDocumentFragment();
for (let i = 0; i < 40000; i++) {
  const d = document.createElement('div');
  d.className = 'row r' + (i % 7);
  d.textContent = 'Row ' + i + ' of a long virtualised-in-theory list';
  frag.appendChild(d);
}
root.appendChild(frag);"""),
    "/js-heap.html": page("JS-heap-heavy app", "<p id=s>allocating…</p>", """
// Retained state, like a big single-page app's in-memory store (~150 MB).
window.store = [];
for (let i = 0; i < 300; i++) {
  window.store.push(Array.from({length: 12500}, (_, j) => ({id: i * 12500 + j, v: j * 1.5})));
}
document.getElementById('s').textContent = 'retained ' + window.store.length * 12500 + ' objects';"""),
    "/js-garbage.html": page("Garbage-heavy page", "<p id=s>churning…</p>", """
// Allocates and drops data, leaving garbage a GC/purge can reclaim.
let keep = null;
for (let round = 0; round < 40; round++) {
  const tmp = Array.from({length: 250000}, (_, j) => ({j, s: 'x' + j}));
  keep = tmp.length;
}
document.getElementById('s').textContent = 'churned, kept ' + keep;"""),
    "/images.html": page("Image-heavy page", "<div id=g></div>", """
// Large decoded bitmaps (canvas backing stores), like a photo gallery.
const g = document.getElementById('g');
for (let i = 0; i < 12; i++) {
  const c = document.createElement('canvas');
  c.width = 1600; c.height = 1200; c.style.width = '100%';
  const x = c.getContext('2d');
  for (let k = 0; k < 400; k++) {
    x.fillStyle = `hsl(${(k * 37 + i * 11) % 360} 70% 50%)`;
    x.fillRect((k * 53) % 1600, (k * 97) % 1200, 120, 90);
  }
  g.appendChild(c);
}"""),
    "/busy.html": page("Busy page (timers)", "<p id=s>0</p>", """
// A page that keeps the CPU busy with timers, like a live dashboard.
let n = 0;
setInterval(() => { let a = 0; for (let i = 0; i < 2e6; i++) a += Math.sqrt(i); n++; document.getElementById('s').textContent = n; }, 50);"""),
    "/webaudio.html": page("Web Audio tone", "<button id=b style='font-size:24px;padding:20px 40px'>Play tone</button><p id=s>stopped</p>", """
let ctx;
document.getElementById('b').onclick = () => {
  if (ctx) { ctx.close(); ctx = null; document.getElementById('s').textContent = 'stopped'; return; }
  ctx = new AudioContext();
  const osc = ctx.createOscillator(), gain = ctx.createGain();
  gain.gain.value = 0.02; osc.connect(gain).connect(ctx.destination); osc.start();
  document.getElementById('s').textContent = 'playing (' + ctx.state + ')';
};"""),
    "/audio.html": page("Audio element", "<button id=b style='font-size:24px;padding:20px 40px'>Play audio</button><audio id=a loop></audio>", """
// One second of a quiet 440 Hz tone as a WAV blob: no network needed.
const rate = 8000, n = rate, buf = new ArrayBuffer(44 + n * 2), v = new DataView(buf);
const str = (o, t) => [...t].forEach((c, i) => v.setUint8(o + i, c.charCodeAt(0)));
str(0, 'RIFF'); v.setUint32(4, 36 + n * 2, true); str(8, 'WAVEfmt '); v.setUint32(16, 16, true);
v.setUint16(20, 1, true); v.setUint16(22, 1, true); v.setUint32(24, rate, true); v.setUint32(28, rate * 2, true);
v.setUint16(32, 2, true); v.setUint16(34, 16, true); str(36, 'data'); v.setUint32(40, n * 2, true);
for (let i = 0; i < n; i++) v.setInt16(44 + i * 2, Math.sin(2 * Math.PI * 440 * i / rate) * 600, true);
const a = document.getElementById('a');
a.src = URL.createObjectURL(new Blob([buf], {type: 'audio/wav'}));
document.getElementById('b').onclick = () => (a.paused ? a.play() : a.pause());"""),
    "/form.html": page("Form with unsaved work",
        '<label>Title <input id=t name=title></label><br><label>Notes<br>'
        '<textarea id=n name=notes rows=8 cols=60></textarea></label>'),
    "/editor.html": page("Rich-text editor",
        '<div id=ed contenteditable style="border:1px solid #bbb;border-radius:6px;padding:8px 12px;min-height:90px">'
        '<p>Notes:</p></div><p>Same-origin frame, then a cross-origin one (localhost):</p>'
        '<iframe id=same src="/frame.html" style="width:100%;height:150px;border:1px solid #bbb"></iframe>'
        '<iframe id=cross src="http://localhost:{port}/frame.html" style="width:100%;height:150px;border:1px solid #bbb"></iframe>'),
    "/frame.html": '<!doctype html><meta charset="utf-8"><body style="font:15px system-ui;margin:8px">'
        '<textarea id=ta rows=2 cols=50></textarea>'
        '<div id=fed contenteditable style="border:1px dashed #999;padding:4px;margin-top:6px">Frame editor</div></body>',
    "/unload.html": page("Page with unload handlers",
        "<p>Registers unload and pagehide handlers, like many large sites.</p>",
        "addEventListener('unload', () => {}); addEventListener('pagehide', () => {});"),
    "/storage.html": page("Cookie and storage test",
        '<p>Open with <code>?set=VALUE</code> to store VALUE in a cookie, localStorage and IndexedDB. '
        'Without it, the page only shows what this profile holds.</p>'
        '<p id=out style="font:20px monospace">reading…</p>', """
const want = new URLSearchParams(location.search).get('set');
if (want) {
  document.cookie = 'ferro=' + encodeURIComponent(want) + '; max-age=86400; path=/';
  localStorage.setItem('ferro', want);
}
const idb = indexedDB.open('ferro', 1);
idb.onupgradeneeded = () => idb.result.createObjectStore('kv');
idb.onsuccess = () => {
  const store = idb.result.transaction('kv', 'readwrite').objectStore('kv');
  if (want) store.put(want, 'v');
  const get = store.get('v');
  get.onsuccess = () => {
    const cookie = (document.cookie.match(/ferro=([^;]*)/) || [])[1];
    document.getElementById('out').textContent =
      'cookie=' + (cookie ? decodeURIComponent(cookie) : '-') +
      ' local=' + (localStorage.getItem('ferro') || '-') +
      ' idb=' + (get.result || '-');
  };
};"""),
    "/downloads.html": page("Download test",
        '<ul style="font-size:20px;line-height:2.2">'
        '<li><a id=small href="/download/report.pdf?size=200000">report.pdf (200 KB)</a></li>'
        '<li><a id=slow href="/download/big%20video.mp4?size=20000000&slow=1">big video.mp4 (20 MB, slow)</a></li>'
        '<li><a id=evil href="/download/x?name=../../.bashrc">a file named ../../.bashrc</a></li>'
        '</ul>'),
    "/permissions.html": page("Permission test",
        '<p>Open with <code>?ask=camera</code>, <code>mic</code>, <code>both</code>, <code>location</code>, '
        '<code>notifications</code> or <code>screen</code>.</p><p id=out style="font:20px monospace">asking…</p>', """
const ask = new URLSearchParams(location.search).get('ask');
const out = (t) => { document.getElementById('out').textContent = ask + ': ' + t; };
const media = (c) => navigator.mediaDevices.getUserMedia(c)
  .then((s) => out('allowed (' + s.getTracks().map((t) => t.kind).join('+') + ')'), (e) => out('refused (' + e.name + ')'));
if (ask === 'camera') media({ video: true });
else if (ask === 'mic') media({ audio: true });
else if (ask === 'both') media({ video: true, audio: true });
else if (ask === 'screen') navigator.mediaDevices.getDisplayMedia({ video: true })
  .then(() => out('allowed'), (e) => out('refused (' + e.name + ')'));
else if (ask === 'location') navigator.geolocation.getCurrentPosition(
  () => out('allowed (position)'),
  (e) => out(e.code === 1 ? 'refused (denied)' : 'allowed (no position: ' + e.code + ')'));
else if (ask === 'notifications') Notification.requestPermission().then((p) => out(p));
else out('nothing asked');"""),
    "/ads.html": page("Ads and trackers test",
        '<p>Each resource below matches EasyList/EasyPrivacy. The server log shows which arrived.</p>'
        '<img src="http://localhost:{port}/ads/banners/banner1.png" width=10 height=10>'
        '<img src="/ok/photo.png" width=10 height=10>'
        '<link rel=prefetch href="http://localhost:{port}/collect?r=prefetch">'
        '<script src="http://localhost:{port}/pagead/conversion.js"></script>'
        '<script src="http://localhost:{port}/beacon.js"></script>'
        '<script src="/ok/app.js"></script>', """
fetch('http://localhost:PORT/collect?data=fetch').catch(() => {});
navigator.sendBeacon('http://localhost:PORT/collect?eid=beacon', 'x');
try { new WebSocket('ws://localhost:PORT/collect?d=websocket'); } catch (e) {}
if ('serviceWorker' in navigator) navigator.serviceWorker.register('/sw.js').catch(() => {});"""),
}

SW = b"""self.addEventListener('install', e => self.skipWaiting());
self.addEventListener('activate', e => {
  e.waitUntil(self.clients.claim().then(() => fetch('http://localhost:PORT/collect?k=serviceworker').catch(() => {})));
});"""

class Handler(BaseHTTPRequestHandler):
    log_file = None
    port = 8765

    def _send(self, code, body, ctype):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _record(self, **entry):
        entry.setdefault("t", time.time())
        line = json.dumps(entry)
        print(line, flush=True)
        if self.log_file:
            with open(self.log_file, "a") as f:
                f.write(line + "\n")

    def do_GET(self):
        self._record(kind="request", host=self.headers.get("Host"), path=self.path)
        path = self.path.split("?")[0]
        if path in PAGES:
            body = PAGES[path].replace("{port}", str(self.port)).replace("PORT", str(self.port))
            self._send(200, body.encode(), "text/html; charset=utf-8")
        elif path.startswith("/download/"):
            self._download(path)
        elif path == "/sw.js":
            self._send(200, SW.replace(b"PORT", str(self.port).encode()), "text/javascript")
        elif path.endswith(".js"):
            self._send(200, b"/* test script */", "text/javascript")
        elif path.endswith(".png"):
            self._send(200, b"", "image/png")
        else:
            self._send(204, b"", "text/plain")

    def _download(self, path):
        """A file sent as an attachment. Query: size (bytes), name (the
        filename the server suggests, default the path's last part) and
        slow (send it over about 20 seconds, to watch progress and cancel)."""
        from urllib.parse import parse_qs, unquote, urlsplit
        q = parse_qs(urlsplit(self.path).query)
        size = int(q.get("size", ["1000"])[0])
        name = q.get("name", [unquote(path.rsplit("/", 1)[-1])])[0]
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Disposition", 'attachment; filename="%s"' % name.replace('"', ""))
        self.send_header("Content-Length", str(size))
        self.end_headers()
        chunk = b"x" * 65536
        sent = 0
        try:
            while sent < size:
                part = chunk[: min(len(chunk), size - sent)]
                self.wfile.write(part)
                sent += len(part)
                if "slow" in q:
                    time.sleep(20 * len(part) / size)
        except (BrokenPipeError, ConnectionResetError):
            self._record(kind="download-aborted", path=path, sent=sent)

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length)
        if self.path == "/log":
            try:
                self._record(kind="lifecycle", **json.loads(raw))
            except (ValueError, TypeError):
                self._record(kind="bad-log", body=raw[:200].decode(errors="replace"))
        else:
            self._record(kind="request", method="POST", host=self.headers.get("Host"), path=self.path)
        self._send(204, b"", "text/plain")

    def log_message(self, *args):
        pass

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--log")
    a = ap.parse_args()
    Handler.port, Handler.log_file = a.port, a.log
    print(f"corpus on http://127.0.0.1:{a.port}/", file=sys.stderr)
    ThreadingHTTPServer(("127.0.0.1", a.port), Handler).serve_forever()

if __name__ == "__main__":
    main()
