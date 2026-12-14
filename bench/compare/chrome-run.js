// Drives Chrome (launched by run.sh with --remote-debugging-port=9333 and
// --load-extension=ext) through the benchmark session.
// Usage: node chrome-run.js <marks-file> <screenshot-prefix>   (needs `playwright`)
const { chromium } = require('playwright');
const S = require('./session');
const [marks, shots] = process.argv.slice(2);
const mark = S.marker(marks);

(async () => {
  const b = await chromium.connectOverCDP('http://127.0.0.1:9333');
  const ctx = b.contexts()[0];
  const first = ctx.pages()[0];
  mark('start');
  for (const [i, url] of S.URLS.entries()) {
    const p = i === 0 && first ? first : await ctx.newPage();
    await p.bringToFront();
    await p.goto(url, { waitUntil: 'load', timeout: 30000 }).catch((e) => console.log('load', url, e.message));
    await S.typeInto(p, url);
    await S.sleep(S.PER_TAB_MS);
  }
  mark('loaded');
  await S.sleep(S.IDLE_MS);
  mark('discard');
  // chrome.tabs.discard, what Memory Saver uses, from the extension's worker.
  const sw = ctx.serviceWorkers().find((w) => w.url().endsWith('/sw.js'));
  console.log('discarded:', JSON.stringify(await sw.evaluate(() => self.discardBackground())));
  await S.sleep(S.AFTER_DISCARD_MS);
  mark('discarded');
  await S.sleep(S.SETTLED_MS);
  mark('check');
  const result = {};
  for (const url of S.CHECKED) {
    await sw.evaluate(async (u) => { const [t] = await chrome.tabs.query({ url: u }); await chrome.tabs.update(t.id, { active: true }); }, url);
    await S.sleep(6000);
    const p = ctx.pages().find((x) => x.url() === url);
    if (!p) { result[url] = 'page not found'; continue; }
    await p.screenshot({ path: `${shots}-${url.split('/').pop()}.png` });
    result[url] = await p.evaluate(S.readBack);
  }
  console.log('survived:', JSON.stringify(result));
  mark('end');
  await b.close().catch(() => {});
})().catch((e) => { console.error(e); process.exit(1); });
