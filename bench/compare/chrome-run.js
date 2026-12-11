// Drives Chrome 158 (launched separately with default flags) through the benchmark.
// Usage: node chrome-run.js <marks-file> <screenshot-prefix>
const { chromium } = require('playwright');
const fs = require('fs');
const [marks, shots] = process.argv.slice(2);
const mark = (m) => fs.appendFileSync(marks, `${m} ${Date.now() / 1000}\n`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const U = 'http://127.0.0.1:8765';
const URLS = ['https://github.com/rust-lang/rust', 'https://www.youtube.com/watch?v=jNQXAC9IVRw',
  'https://gitlab.com/explore/projects', 'https://tanmaysarkar.dev', `${U}/editor.html`, `${U}/form.html`, `${U}/article.html`];
(async () => {
  const b = await chromium.connectOverCDP('http://127.0.0.1:9333');
  const ctx = b.contexts()[0];
  const first = ctx.pages()[0];
  const pages = [];
  mark('start');
  for (const [i, url] of URLS.entries()) {
    const p = i === 0 && first ? first : await ctx.newPage();
    pages.push(p);
    await p.bringToFront();
    await p.goto(url, { waitUntil: 'load', timeout: 30000 }).catch((e) => console.log('load', url, e.message));
    if (url.endsWith('editor.html')) {
      await p.click('#ed p'); await p.keyboard.press('End'); await p.keyboard.type(' pack warm layers.');
      await p.keyboard.press('Enter'); await p.keyboard.type('Permit for Nubra.');
      await p.frameLocator('#same').locator('#ta').fill('Frame notes');
      await p.frameLocator('#same').locator('#fed').click(); await p.keyboard.press('End'); await p.keyboard.type(', edited');
    }
    if (url.endsWith('form.html')) {
      await p.fill('#t', 'Trip to Ladakh'); await p.fill('#n', 'Day 1: Leh, acclimatise. Day 2: Khardung La.');
    }
    await sleep(12000);
  }
  mark('loaded');
  await sleep(150000);   // same wall-clock gap Ferro needs for its timed discards
  mark('discard');
  const sw = ctx.serviceWorkers().find((w) => w.url().endsWith('/sw.js'));
  console.log('discarded:', JSON.stringify(await sw.evaluate(async () => {
    const out = [];
    for (const t of await chrome.tabs.query({})) if (!t.active) {
      try { await chrome.tabs.discard(t.id); out.push(t.title); } catch (e) { out.push('ERR ' + e.message); }
    }
    return out;
  })));
  await sleep(35000);
  mark('discarded');
  await sleep(30000);
  mark('check');
  // Reopen the editor and form tabs and read back what survived.
  const result = {};
  for (const url of [`${U}/editor.html`, `${U}/form.html`]) {
    await sw.evaluate(async (u) => { const [t] = await chrome.tabs.query({ url: u }); await chrome.tabs.update(t.id, { active: true }); }, url);
    await sleep(6000);
    const p = ctx.pages().find((x) => x.url() === url);
    if (!p) { result[url] = 'page not found'; continue; }
    await p.screenshot({ path: `${shots}-${url.split('/').pop()}.png` });
    result[url] = await p.evaluate(() => ({
      editor: document.querySelector('#ed')?.innerText, frameText: document.querySelector('#same')?.contentDocument?.querySelector('#ta')?.value,
      frameEditor: document.querySelector('#same')?.contentDocument?.querySelector('#fed')?.innerText,
      title: document.querySelector('#t')?.value, notes: document.querySelector('#n')?.value,
      canGoBack: history.length > 1 }));
  }
  console.log('survived:', JSON.stringify(result));
  mark('end');
  await b.close().catch(() => {});
})().catch((e) => { console.error(e); process.exit(1); });
