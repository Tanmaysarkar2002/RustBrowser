// Drives Firefox (launched separately with --remote-debugging-port=9334)
// through the same session as chrome-run.js, over WebDriver BiDi.
// Usage: node firefox-run.js <marks-file> <screenshot-prefix>   (needs `puppeteer-core`)
const puppeteer = require('puppeteer-core');
const path = require('path');
const S = require('./session');
const [marks, shots] = process.argv.slice(2);
const mark = S.marker(marks);

// Ask the extension (ext-firefox) through the active page's address; see bg.js.
async function ask(page, command) {
  const base = page.url().split('#')[0];
  await page.evaluate((h) => { location.hash = h; }, `rb-${command}`);
  for (let i = 0; i < 100; i++) {
    await S.sleep(100);
    const m = page.url().match(/#rb-done=(.*)$/);
    if (m) {
      await page.evaluate(() => history.replaceState(null, '', location.pathname));
      return JSON.parse(decodeURIComponent(m[1]));
    }
  }
  throw new Error(`no answer to ${command} on ${base}`);
}

(async () => {
  const b = await puppeteer.connect({ browserWSEndpoint: 'ws://127.0.0.1:9334/session', protocol: 'webDriverBiDi' });
  await b.installExtension(path.join(__dirname, 'ext-firefox'));
  const first = (await b.pages())[0];
  const pages = [];
  mark('start');
  for (const [i, url] of S.URLS.entries()) {
    const p = i === 0 && first ? first : await b.newPage();
    pages.push(p);
    await p.bringToFront();
    await p.goto(url, { waitUntil: 'load', timeout: 30000 }).catch((e) => console.log('load', url, e.message));
    await S.typeInto(p, url);
    await S.sleep(S.PER_TAB_MS);
  }
  mark('loaded');
  await S.sleep(S.IDLE_MS);
  mark('discard');
  const front = pages[pages.length - 1];
  console.log('discarded:', JSON.stringify(await ask(front, 'discard')));
  await S.sleep(S.AFTER_DISCARD_MS);
  mark('discarded');
  await S.sleep(S.SETTLED_MS);
  mark('check');
  const result = {};
  let active = front;
  for (const url of S.CHECKED) {
    if (!(await ask(active, `activate=${encodeURIComponent(url)}`))) { result[url] = 'tab not found'; continue; }
    await S.sleep(6000);
    const p = (await b.pages()).find((x) => x.url().split('#')[0] === url);
    if (!p) { result[url] = 'page not found'; continue; }
    active = p;
    await p.screenshot({ path: `${shots}-${url.split('/').pop()}.png` });
    result[url] = await p.evaluate(S.readBack);
  }
  console.log('survived:', JSON.stringify(result));
  mark('end');
  await b.disconnect().catch(() => {});
})().catch((e) => { console.error(e); process.exit(1); });
