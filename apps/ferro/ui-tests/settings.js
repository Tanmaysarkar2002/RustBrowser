// Checks the Settings page on its own in headless Chromium: what it shows
// and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/settings.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/settings.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:');
const state = (o = {}) => ({
  private: false,
  search_engine: 'duckduckgo',
  engines: [
    { id: 'duckduckgo', name: 'DuckDuckGo' }, { id: 'google', name: 'Google' },
    { id: 'brave', name: 'Brave Search' }, { id: 'x', name: '<img src=x onerror=alert(1)>' },
  ],
  sleep_after: 'five_minutes',
  sleep_choices: [
    { id: 'one_minute', name: 'After 1 minute' }, { id: 'five_minutes', name: 'After 5 minutes' },
    { id: 'never', name: 'Only when memory runs low' },
  ],
  ask_where: false, saved: true, ad_blocking: true, lists: { state: 'ready', updated: 1765584000 }, version: '0.1.0', chromium: '158.0.8127.108',
  ...o,
});
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 1000, height: 1100 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  p.on('dialog', (d) => { console.log('FAIL script ran from a choice name'); process.exitCode = 1; d.dismiss(); });
  await p.setContent(html);
  const last = () => JSON.stringify(sent[sent.length - 1]);
  let failed = 0;
  const check = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last())); };
  const render = (s) => p.evaluate((s) => rb.render(s), s);

  await render(state());
  await p.evaluate(() => rb.open());
  check('engine choices shown', (await p.locator('#engine option').count()) === 4);
  check('names are text', (await p.locator('#engine option').nth(3).textContent()) === '<img src=x onerror=alert(1)>');
  check('current engine selected', (await p.locator('#engine').inputValue()) === 'duckduckgo');
  check('open focuses the first setting', await p.evaluate(() => document.activeElement.id === 'engine'));
  check('sleep choice selected', (await p.locator('#sleep').inputValue()) === 'five_minutes');
  check('ad blocking on', await p.locator('#ads').isChecked() && (await p.locator('#ads-help').textContent()).includes('EasyList'));
  check('no retry when ready', !(await p.locator('#ads-retry').isVisible()));
  check('about shows versions', (await p.locator('#version').textContent()) === 'Ferro 0.1.0'
    && (await p.locator('#chromium').textContent()).includes('158.0.8127.108'));
  check('saved explained', (await p.locator('#saved-help').textContent()).includes('encrypted'));

  await p.selectOption('#engine', 'brave');
  check('choosing an engine sends it', last() === JSON.stringify({ cmd: 'set_search_engine', engine: 'brave' }));
  await p.selectOption('#sleep', 'never');
  check('choosing a sleep time sends it', last() === JSON.stringify({ cmd: 'set_sleep_after', after: 'never' }));
  await p.click('#ask');
  check('ask switch sends it', last() === JSON.stringify({ cmd: 'ask_where_to_save', on: true }));

  // A render with the same choices keeps the selects (and what is focused).
  await p.focus('#sleep');
  await render(state({ search_engine: 'brave', sleep_after: 'never', ask_where: true }));
  check('render keeps focus', await p.evaluate(() => document.activeElement.id === 'sleep'));
  check('render shows new values', (await p.locator('#engine').inputValue()) === 'brave' && await p.locator('#ask').isChecked());

  // Clear browsing data: ask first, then send what is ticked.
  const n = sent.length;
  await p.click('#clear');
  check('clear asks first', sent.length === n && (await p.locator('#clear-msg').textContent()).includes('cannot be undone'));
  await p.click('#clear-no');
  check('cancel sends nothing', sent.length === n && !(await p.locator('#clear-no').isVisible()));
  await p.click('#c-cookies');
  await p.click('#clear');
  await p.click('#clear');
  check('clear sends the ticked kinds', last() === JSON.stringify({ cmd: 'clear_data', history: true, downloads: false, cookies: true, cache: true }));
  check('clear reports it', (await p.locator('#clear-msg').textContent()) === 'Cleared.');
  for (const k of ['history', 'cookies', 'cache']) await p.click('#c-' + k);
  check('nothing ticked: no clearing', await p.locator('#clear').isDisabled());
  await p.click('#c-history');
  await p.click('#clear');
  await p.keyboard.press('Escape');
  check('Esc cancels the question first', sent.length > 0 && last().includes('clear_data') && !(await p.locator('#clear-no').isVisible()));
  await p.keyboard.press('Escape');
  check('Esc closes', last() === JSON.stringify({ cmd: 'settings_close' }));

  await p.click('#ads');
  check('ad blocking switch sends it', last() === JSON.stringify({ cmd: 'set_ad_blocking', on: false }));
  await render(state({ ad_blocking: false }));
  check('off explained', !(await p.locator('#ads').isChecked()) && (await p.locator('#ads-help').textContent()).startsWith('Off'));
  await render(state({ lists: { state: 'fetching' } }));
  check('fetching shown', (await p.locator('#ads-help').textContent()).includes('Getting'));
  await render(state({ lists: { state: 'failed' } }));
  check('failure offers a retry', await p.locator('#ads-retry').isVisible());
  await p.click('#ads-retry');
  check('retry sends it', last() === JSON.stringify({ cmd: 'refresh_filter_lists' }));
  await render(state({ ad_blocking: false, lists: { state: 'failed' } }));
  check('no retry while off', !(await p.locator('#ads-retry').isVisible()));
  await render(state({ saved: false }));
  check('not saved explained', (await p.locator('#saved-help').textContent()).includes('until Ferro closes'));

  await render(state({ private: true }));
  check('private: no clearing', !(await p.locator('#clear-card').isVisible()) && await p.locator('#clear-private').isVisible());
  check('private tint', await p.evaluate(() => document.body.classList.contains('private')));
  await render(state());
  await p.screenshot({ path: process.env.SHOT || '/dev/null', fullPage: true }).catch(() => {});

  await b.close();
  if (failed) process.exitCode = 1;
})();
