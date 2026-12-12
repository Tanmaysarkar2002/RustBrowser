// Checks the downloads page on its own in headless Chromium: what it shows
// and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/downloads.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/downloads.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:');
const now = Math.floor(Date.now() / 1000);
const item = (id, name, state, o = {}) => ({ id, name, site: 'files.example', started: now - 60, received: 5e6, total: 2e7, state, ...o });
const page = (o = {}) => ({
  private: false, saved: true, ask_where: false,
  items: [
    item(6, 'big video.mp4', 'progress'),
    item(5, 'paused.iso', 'paused'),
    item(4, 'report.pdf', 'done', { received: 2e5, total: 2e5 }),
    item(3, 'gone.zip', 'deleted'),
    item(2, '<img src=x onerror=alert(1)>.exe', 'failed', { site: '' }),
    item(1, 'old.tar.gz', 'interrupted', { started: now - 3 * 86400 }),
  ], ...o });
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 1000, height: 760 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  await p.setContent(html);
  const last = () => JSON.stringify(sent[sent.length - 1]);
  let failed = 0;
  const check = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last())); };
  check('empty state', (await p.locator('.empty').textContent()).includes('No downloads yet'));
  await p.evaluate((s) => rb.render(s), page());
  await p.evaluate(() => rb.open());
  check('search focused on open', await p.evaluate(() => document.activeElement.id === 'q'));
  check('six rows', await p.locator('.row').count() === 6);
  check('grouped by day', (await p.locator('.day').allTextContents()).join('|').startsWith('Today|'));
  check('names as text', await p.locator('.row img').count() === 0 && await p.locator('.row[data-id="2"] .name').textContent() === '<img src=x onerror=alert(1)>.exe');
  check('type badge', await p.locator('.row[data-id="4"] .type').textContent() === 'PDF');
  check('progress meta', (await p.locator('.row[data-id="6"] .meta').textContent()).startsWith('files.example · 4.8 MB of 19 MB'));
  check('deleted meta', (await p.locator('.row[data-id="3"] .meta').textContent()).includes('File deleted'));
  check('interrupted meta', (await p.locator('.row[data-id="1"] .meta').textContent()).includes('Interrupted when Ferro closed'));
  const acts = async (id) => (await p.locator(`.row[data-id="${id}"] .act`).evaluateAll((bs) => bs.map((b) => b.dataset.action))).join(',');
  check('running actions', await acts(6) === 'pause,cancel');
  check('paused actions', await acts(5) === 'resume,cancel');
  check('done actions', await acts(4) === 'show,remove');
  check('failed actions', await acts(2) === 'retry,remove');
  await p.click('.row[data-id="4"] [data-action="show"]');
  check('show msg', last() === JSON.stringify({ cmd: 'download', id: 4, action: 'show' }));
  await p.click('.row[data-id="1"] [data-action="retry"]');
  check('retry msg', last() === JSON.stringify({ cmd: 'download', id: 1, action: 'retry' }));
  await p.click('.row[data-id="3"] [data-action="remove"]');
  check('remove msg', last() === JSON.stringify({ cmd: 'download', id: 3, action: 'remove' }));
  // Search by name and by site.
  await p.fill('#q', 'REPORT');
  check('search by name', await p.locator('.row').count() === 1);
  await p.fill('#q', 'files.ex');
  check('search by site', await p.locator('.row').count() === 5);
  await p.fill('#q', 'nothing-like-this');
  check('no matches', (await p.locator('.empty').textContent()).includes('No matching downloads'));
  await p.keyboard.press('Escape');
  check('Esc clears search first', await p.inputValue('#q') === '' && await p.locator('.row').count() === 6);
  await p.keyboard.press('Escape');
  check('Esc then closes', last() === JSON.stringify({ cmd: 'downloads_close' }));
  // Updates keep keyboard focus on the same button.
  await p.focus('.row[data-id="6"] [data-action="cancel"]');
  await p.evaluate((s) => rb.render(s), page());
  check('focus kept across updates', await p.evaluate(() => document.activeElement.dataset.action === 'cancel' && document.activeElement.closest('.row').dataset.id === '6'));
  await p.click('#ask');
  check('ask msg', last() === JSON.stringify({ cmd: 'ask_where_to_save', on: true }));
  await p.click('#clear');
  check('clear msg', last() === JSON.stringify({ cmd: 'clear_download_history' }));
  check('saved note', (await p.locator('#note').textContent()).includes('saved encrypted'));
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await p.evaluate((s) => rb.render(s), page({ private: true, saved: false }));
  check('private note and tint', (await p.locator('#note').textContent()).includes('private window') && await p.evaluate(() => getComputedStyle(document.body).backgroundColor) === 'rgb(228, 224, 238)');
  await p.evaluate((s) => rb.render(s), page({ items: [item(9, 'a.bin', 'progress')] }));
  check('no clear with only running', !(await p.locator('#clear').isVisible()));
  await b.close();
  if (failed) process.exitCode = 1;
})();
