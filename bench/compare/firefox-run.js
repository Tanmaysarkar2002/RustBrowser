// Drives Firefox (launched separately with --remote-debugging-port=9334)
// through the same session as chrome-run.js, over WebDriver BiDi.
// Usage: node firefox-run.js <marks-file> <screenshot-prefix>   (needs `puppeteer-core`)
const puppeteer = require('puppeteer-core');
const fs = require('fs');
const path = require('path');
const [marks, shots] = process.argv.slice(2);
const mark = (m) => fs.appendFileSync(marks, `${m} ${Date.now() / 1000}\n`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const U = 'http://127.0.0.1:8765';
const URLS = ['https://github.com/rust-lang/rust', 'https://www.youtube.com/watch?v=jNQXAC9IVRw',
  'https://gitlab.com/explore/projects', 'https://tanmaysarkar.dev', `${U}/editor.html`, `${U}/form.html`, `${U}/article.html`];

// Ask the extension (ext-firefox) through the active page's address; see bg.js.
async function ask(page, command) {
  const base = page.url().split('#')[0];
  await page.evaluate((h) => { location.hash = h; }, `rb-${command}`);
  for (let i = 0; i < 100; i++) {
    await sleep(100);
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
  for (const [i, url] of URLS.entries()) {
    const p = i === 0 && first ? first : await b.newPage();
    pages.push(p);
    await p.bringToFront();
    await p.goto(url, { waitUntil: 'load', timeout: 30000 }).catch((e) => console.log('load', url, e.message));
    if (url.endsWith('editor.html')) {
      await p.click('#ed p'); await p.keyboard.press('End'); await p.keyboard.type(' pack warm layers.');
      await p.keyboard.press('Enter'); await p.keyboard.type('Permit for Nubra.');
      const frame = await (await p.$('#same')).contentFrame();
      await frame.type('#ta', 'Frame notes');
      await frame.click('#fed'); await p.keyboard.press('End'); await p.keyboard.type(', edited');
    }
    if (url.endsWith('form.html')) {
      await p.type('#t', 'Trip to Ladakh'); await p.type('#n', 'Day 1: Leh, acclimatise. Day 2: Khardung La.');
    }
    await sleep(12000);
  }
  mark('loaded');
  await sleep(150000);   // same wall-clock gap Ferro needs for its timed discards
  mark('discard');
  const front = pages[pages.length - 1];
  console.log('discarded:', JSON.stringify(await ask(front, 'discard')));
  await sleep(35000);
  mark('discarded');
  await sleep(30000);
  mark('check');
  // Reopen the editor and form tabs and read back what survived.
  const result = {};
  let active = front;
  for (const url of [`${U}/editor.html`, `${U}/form.html`]) {
    if (!(await ask(active, `activate=${encodeURIComponent(url)}`))) { result[url] = 'tab not found'; continue; }
    await sleep(6000);
    const p = (await b.pages()).find((x) => x.url().split('#')[0] === url);
    if (!p) { result[url] = 'page not found'; continue; }
    active = p;
    await p.screenshot({ path: `${shots}-${url.split('/').pop()}.png` });
    result[url] = await p.evaluate(() => ({
      editor: document.querySelector('#ed')?.innerText, frameText: document.querySelector('#same')?.contentDocument?.querySelector('#ta')?.value,
      frameEditor: document.querySelector('#same')?.contentDocument?.querySelector('#fed')?.innerText,
      title: document.querySelector('#t')?.value, notes: document.querySelector('#n')?.value,
      canGoBack: history.length > 1 }));
  }
  console.log('survived:', JSON.stringify(result));
  mark('end');
  await b.disconnect().catch(() => {});
})().catch((e) => { console.error(e); process.exit(1); });
