// Checks the find bar on its own in headless Chromium: what it shows and
// the messages it sends to the core.
// Run: node apps/ferro/ui-tests/find.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/find.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:');
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 380, height: 44 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  await p.setContent(html);
  const last = () => JSON.stringify(sent[sent.length - 1]);
  let failed = 0;
  const check = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last())); };
  const count = () => p.locator('#count').textContent();

  await p.evaluate(() => rb.open({ private: false, q: '' }));
  check('open focuses the input', await p.evaluate(() => document.activeElement.id === 'q'));
  check('no count before a search', (await count()) === '');
  check('steps disabled with no matches', await p.locator('#next').isDisabled() && await p.locator('#prev').isDisabled());
  await p.keyboard.type('ab');
  check('typing searches afresh', last() === JSON.stringify({ cmd: 'find_query', q: 'ab' }));
  await p.evaluate(() => rb.result({ count: 12, active: 3 }));
  await p.evaluate(() => rb.result({ count: 12, active: 0 }));
  check('count before a match is selected', (await count()) === '12 matches');
  await p.evaluate(() => rb.result({ count: 12, active: 3 }));
  check('count shown', (await count()) === '3 of 12');
  check('steps enabled', !(await p.locator('#next').isDisabled()));
  await p.press('#q', 'Enter');
  check('enter: next', last() === JSON.stringify({ cmd: 'find_step', forward: true }));
  await p.press('#q', 'Shift+Enter');
  check('shift enter: previous', last() === JSON.stringify({ cmd: 'find_step', forward: false }));
  await p.click('#prev');
  check('previous button', last() === JSON.stringify({ cmd: 'find_step', forward: false }));
  await p.click('#next');
  check('next button', last() === JSON.stringify({ cmd: 'find_step', forward: true }));
  await p.evaluate(() => rb.result({ count: 0, active: 0 }));
  check('no results', (await count()) === 'No results' && await p.locator('#count').evaluate((e) => e.classList.contains('none')));
  const n = sent.length;
  await p.press('#q', 'Enter');
  check('enter with no matches still steps (the page may have changed)', sent.length === n + 1);
  await p.fill('#q', '');
  check('cleared: count hidden', (await count()) === '' && last() === JSON.stringify({ cmd: 'find_query', q: '' }));
  const m = sent.length;
  await p.press('#q', 'Enter');
  check('enter with no text sends nothing', sent.length === m);
  await p.press('#q', 'Escape');
  check('escape closes', last() === JSON.stringify({ cmd: 'find_close' }));
  await p.click('#close');
  check('close button', last() === JSON.stringify({ cmd: 'find_close' }));

  await p.evaluate(() => rb.open({ private: true, q: '<img src=x onerror=alert(1)>' }));
  check('reopens with the last search, selected', (await p.inputValue('#q')) === '<img src=x onerror=alert(1)>'
    && await p.evaluate(() => document.activeElement.selectionStart === 0 && document.activeElement.selectionEnd === document.activeElement.value.length));
  check('a reopen clears the old count', (await count()) === '');
  check('private tint', await p.evaluate(() => document.body.classList.contains('private')));
  await p.evaluate(() => rb.result({ count: 1, active: 1 }));
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await b.close();
  if (failed) process.exitCode = 1;
})();
