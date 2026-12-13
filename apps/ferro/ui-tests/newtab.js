// Checks the new-tab page on its own in headless Chromium: what it shows
// and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/newtab.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/newtab.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:');
const tile = (host, title, url = `https://${host}/`) => ({ url, title, host, site: host.replace(/^www\./, '') });
const state = (o = {}) => ({
  private: false,
  engine: 'DuckDuckGo',
  top: [tile('github.com', 'GitHub'), tile('www.wikipedia.org', 'Wikipedia'), tile('evil.example', '<img src=x onerror=alert(1)>')],
  bookmarks: [{ url: 'https://docs.rs/', title: 'Docs.rs', host: 'docs.rs', site: null }],
  ...o,
});
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 1000, height: 760 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  p.on('dialog', (d) => { console.log('FAIL script ran from a title'); process.exitCode = 1; d.dismiss(); });
  await p.setContent(html);
  const last = () => JSON.stringify(sent[sent.length - 1]);
  let failed = 0;
  const check = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last())); };
  const render = (s) => p.evaluate((s) => rb.render(s), s);

  await render(state());
  await p.evaluate(() => rb.open());
  check('open focuses the search box', await p.evaluate(() => document.activeElement.id === 'q'));
  check('search names the engine', (await p.getAttribute('#q', 'placeholder')).includes('DuckDuckGo'));
  check('most visited shown', (await p.locator('#top .tile').count()) === 3);
  check('sites by short name', (await p.locator('#top .name').nth(1).textContent()) === 'wikipedia.org');
  check('letter tiles', (await p.locator('#top .fav').first().textContent()) === 'G');
  check('titles are text', (await p.locator('#top .open').nth(2).getAttribute('title')).startsWith('<img'));
  check('bookmarks shown', (await p.locator('#marks .chip').count()) === 1
    && (await p.locator('#marks .name').textContent()) === 'Docs.rs');
  check('no note with tiles', !(await p.locator('#note').isVisible()));

  await p.fill('#q', 'rust borrow checker');
  await p.press('#q', 'Enter');
  check('enter searches', last() === JSON.stringify({ cmd: 'navigate', input: 'rust borrow checker' }));
  const count = sent.length;
  await p.fill('#q', '   ');
  await p.press('#q', 'Enter');
  check('blank input sends nothing', sent.length === count);
  await p.fill('#q', 'abc');
  await p.press('#q', 'Escape');
  check('escape clears', (await p.inputValue('#q')) === '');

  await p.click('#top .open >> nth=0');
  check('tile opens here', last() === JSON.stringify({ cmd: 'new_tab_open', url: 'https://github.com/', new_tab: false }));
  await p.click('#marks .chip', { modifiers: ['Control'] });
  check('ctrl-click opens a new tab', last() === JSON.stringify({ cmd: 'new_tab_open', url: 'https://docs.rs/', new_tab: true }));
  await p.click('#top .open >> nth=1', { button: 'middle' });
  check('middle-click opens a new tab', last() === JSON.stringify({ cmd: 'new_tab_open', url: 'https://www.wikipedia.org/', new_tab: true }));
  await p.hover('#top .tile >> nth=1');
  await p.click('#top .remove >> nth=1');
  check('remove forgets the site', last() === JSON.stringify({ cmd: 'new_tab_remove_site', site: 'wikipedia.org' }));

  await render(state({ engine: 'Google', top: [], bookmarks: [] }));
  check('engine follows settings', (await p.getAttribute('#q', 'placeholder')).includes('Google'));
  check('empty: sections hidden', !(await p.locator('#top-section').isVisible()) && !(await p.locator('#marks-section').isVisible()));
  check('empty: a note', (await p.locator('#note').textContent()).includes('visit most'));
  await p.fill('#q', 'kept');
  await render(state());
  check('render keeps what is typed', (await p.inputValue('#q')) === 'kept');

  await render(state({ private: true, top: [] }));
  check('private tint', await p.evaluate(() => document.body.classList.contains('private')));
  check('private note', (await p.locator('#note').textContent()).startsWith('Private window'));
  await render(state());
  await p.fill('#q', '');
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});

  await b.close();
  if (failed) process.exitCode = 1;
})();
