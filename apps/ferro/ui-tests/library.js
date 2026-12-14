// Checks the history and bookmarks page on its own in headless Chromium:
// what it shows and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/library.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/library.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:')
  .replace('/*%RB_SITE_JS%*/', () => fs.readFileSync(path.join(__dirname, '../src/ui/site.js'), 'utf8'));
const now = Math.floor(Date.now() / 1000);
const visit = (url, title, ago, visits = 1) => ({ url, title, host: new URL(url).hostname.replace(/^www\./, ''), time: now - ago, visits });
const state = (o = {}) => ({
  private: false, view: 'history', saved: true, q: '',
  history: [
    visit('https://doc.rust-lang.org/book/', 'The Rust Book', 60, 4),
    visit('https://news.example/a', '<img src=x onerror=alert(1)>', 120),
    visit('https://www.old.example/', '', 3 * 86400),
  ],
  history_total: 3,
  bookmarks: [],
  ...o,
});
const bookmarks = [
  { id: 2, url: 'https://crates.io/', title: 'crates.io', host: 'crates.io', added: now - 86400 },
  { id: 1, url: 'https://ferris.example/', title: 'Ferris', host: 'ferris.example', added: now - 5 * 86400 },
];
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
  const render = (s) => p.evaluate((s) => rb.render(s), s);

  await render(state({ history: [], history_total: 0 }));
  check('empty history', (await p.locator('.empty').textContent()).includes('No history yet'));
  check('no clear button when empty', !(await p.locator('#clear').isVisible()));
  await render(state());
  await p.evaluate(() => rb.open());
  check('search focused on open', await p.evaluate(() => document.activeElement.id === 'q'));
  check('history tab selected', await p.locator('#v-history').getAttribute('aria-selected') === 'true');
  check('three rows', await p.locator('.row').count() === 3);
  check('grouped by day', (await p.locator('.day').allTextContents()).join('|').startsWith('Today|'));
  check('title as text', await p.locator('.row .name').nth(1).textContent() === '<img src=x onerror=alert(1)>'
    && await p.locator('.row img').count() === 0);
  check('url when no title', await p.locator('.row .name').nth(2).textContent() === 'old.example');
  check('visits shown', (await p.locator('.row .meta').first().textContent()).includes('4 visits'));
  check('saved note', (await p.locator('#note').textContent()).includes('encrypted'));

  await p.locator('.row .open').first().click();
  check('open msg', last() === JSON.stringify({ cmd: 'library_open', url: 'https://doc.rust-lang.org/book/' }));
  await p.locator('.row').nth(1).hover();
  await p.locator('.row').nth(1).locator('[data-action="remove"]').click();
  check('remove msg', last() === JSON.stringify({ cmd: 'history_remove', url: 'https://news.example/a' }));

  await p.fill('#q', 'rust');
  await p.waitForTimeout(150);
  check('query msg (debounced)', last() === JSON.stringify({ cmd: 'library_query', q: 'rust' }));
  await render(state({ q: 'rust', history: [] }));
  check('typed text kept across render', await p.inputValue('#q') === 'rust');
  check('no matches', (await p.locator('.empty').textContent()).includes('No matching pages'));
  await p.keyboard.press('Escape');
  check('Esc clears search first', await p.inputValue('#q') === '' && last() === JSON.stringify({ cmd: 'library_query', q: '' }));

  // Clear history asks first.
  await render(state());
  await p.click('#clear');
  check('confirm shown', await p.locator('#confirm').isVisible() && (await p.locator('#confirm-text').textContent()).includes('3 pages'));
  await p.click('#clear-no');
  check('cancel sends nothing', !sent.some((m) => m.cmd === 'history_clear') && await p.locator('#clear').isVisible());
  await p.click('#clear');
  await p.click('#clear-yes');
  check('clear msg', last() === JSON.stringify({ cmd: 'history_clear' }));

  // Long lists end with a note.
  const many = Array.from({ length: 300 }, (_, i) => visit(`https://s${i}.example/`, 'Page ' + i, i * 60));
  await render(state({ history: many, history_total: 5000 }));
  check('limit note', (await p.locator('.more').textContent()).includes('300 most recent'));

  // Bookmarks.
  await p.click('#v-bookmarks');
  check('view msg', last() === JSON.stringify({ cmd: 'library', view: 'bookmarks' }));
  await render(state({ view: 'bookmarks', bookmarks, history: [] }));
  check('bookmarks tab selected', await p.locator('#v-bookmarks').getAttribute('aria-selected') === 'true');
  check('two bookmarks', await p.locator('.row').count() === 2);
  check('no clear button for bookmarks', !(await p.locator('#clear').isVisible()));
  check('placeholder follows view', await p.getAttribute('#q', 'placeholder') === 'Search bookmarks');
  await p.locator('.row').first().hover();
  await p.locator('.row').first().locator('[data-action="delete"]').click();
  check('delete msg', last() === JSON.stringify({ cmd: 'bookmark_remove', id: 2 }));
  await p.locator('.row').nth(1).hover();
  await p.locator('.row').nth(1).locator('[data-action="rename"]').click();
  await p.waitForTimeout(50);
  check('rename field focused', await p.evaluate(() => document.activeElement.className === 'rename'));
  await p.keyboard.press('Escape');
  check('Esc cancels rename', await p.locator('.rename').count() === 0 && !sent.some((m) => m.cmd === 'bookmark_rename')
    && !sent.some((m) => m.cmd === 'library_close'));
  await p.locator('.row').nth(1).hover();
  await p.locator('.row').nth(1).locator('[data-action="rename"]').click();
  await p.waitForTimeout(50);
  await p.keyboard.press('Control+A');
  await p.keyboard.type('Ferris the crab');
  await p.keyboard.press('Enter');
  check('rename msg', last() === JSON.stringify({ cmd: 'bookmark_rename', id: 1, title: 'Ferris the crab' }));
  check('rename sent once', sent.filter((m) => m.cmd === 'bookmark_rename').length === 1);
  await render(state({ view: 'bookmarks', bookmarks: [] }));
  check('empty bookmarks hint', (await p.locator('.empty').textContent()).includes('Ctrl+D'));

  // Private window: no history, bookmarks still there.
  await render(state({ private: true, view: 'history', history: [], history_total: 0, saved: false }));
  check('private: no history', (await p.locator('.empty').textContent()).includes('No history in a private window')
    && await p.evaluate(() => document.body.classList.contains('private')));
  check('private: no clear', !(await p.locator('#clear').isVisible()));
  await render(state({ saved: false }));
  check('unsaved note', (await p.locator('#note').textContent()).includes('until Ferro closes'));

  await p.locator('#q').focus();
  await p.keyboard.press('Escape');
  check('Esc closes', last() === JSON.stringify({ cmd: 'library_close' }));
  await render(state());
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await b.close();
  if (failed) process.exitCode = 1;
})();
