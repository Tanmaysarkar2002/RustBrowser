// Checks the new-tab page on its own in headless Chromium: what it shows
// and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/newtab.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/newtab.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:')
  .replace('/*%RB_SITE_JS%*/', () => fs.readFileSync(path.join(__dirname, '../src/ui/site.js'), 'utf8'));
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
  // Keys typed just after Ctrl+T, before the shell's open(), are kept.
  await p.fill('#q', 'b');
  await p.evaluate(() => rb.open());
  check('open keeps typed text', (await p.inputValue('#q')) === 'b');
  await p.evaluate(() => rb.reset());
  check('reset clears', (await p.inputValue('#q')) === '');
  await p.evaluate(() => document.body.focus());
  await p.locator('#q').evaluate((q) => q.blur());
  await p.keyboard.type('xy');
  check('typing on the page goes to the box', (await p.inputValue('#q')) === 'xy');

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

  // Site icons: asked for once, shown over the letter, forgotten on reset.
  const asks = () => sent.filter((m) => m.cmd === 'icons');
  check('icons asked once per site', JSON.stringify(asks().flatMap((m) => m.sites).sort())
    === JSON.stringify(['docs.rs', 'evil.example', 'github.com', 'wikipedia.org']));
  const PNG = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
  await p.evaluate((png) => rb.icons({ 'github.com': png, 'docs.rs': 'javascript:alert(1)' }), PNG);
  const hasIcon = (sel) => p.locator(sel).evaluate((el) => el.classList.contains('has-icon') && el.style.backgroundImage.includes('data:image/png'));
  check('icon replaces the letter', await hasIcon('#top .fav >> nth=0'));
  check('only PNG data URLs', !(await hasIcon('#marks .fav')));
  check('www sites share the icon key', (await p.locator('#top .fav >> nth=1').getAttribute('data-site')) === 'wikipedia.org');
  const before = asks().length;
  await render(state({ engine: 'Bing' }));
  check('icon kept on render', await hasIcon('#top .fav >> nth=0'));
  check('no new asks on render', asks().length === before);
  await p.evaluate(() => rb.icons(null));
  await p.evaluate(() => new Promise((r) => setTimeout(r, 0)));
  check('reset forgets icons', !(await hasIcon('#top .fav >> nth=0')));
  check('reset asks again', asks().length === before + 1 && asks()[before].sites.length === 4);
  await p.evaluate((png) => rb.icons({ 'github.com': png }), PNG);
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});

  await b.close();
  if (failed) process.exitCode = 1;
})();
