// Checks the toolbar page on its own in headless Chromium: the permission
// prompt, by what it shows and the messages it sends to the core.
// Run: node apps/ferro/ui-tests/toolbar.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/toolbar.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:');
const state = (o = {}) => ({ active: 1, url: 'https://meet.example/', can_back: false, can_forward: false, blocked: 0, shields: true, devtools: false, prompt: null, ...o });
const prompt = (o = {}) => ({ id: 7, site: 'meet.example', text: 'use your camera and microphone', kinds: ['camera', 'microphone'], ...o });
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 900, height: 48 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  await p.setContent(html);
  const last = () => JSON.stringify(sent.filter((m) => m.cmd === 'permission').pop());
  let failed = 0;
  const check = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last())); };
  await p.evaluate((s) => rb.render(s), state());
  check('address shown, no prompt', await p.locator('#address').isVisible() && !(await p.locator('#prompt').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ prompt: prompt() }));
  check('prompt replaces the address', await p.locator('#prompt').isVisible() && !(await p.locator('#address').isVisible()));
  check('prompt text', await p.locator('#prompt-text').textContent() === 'meet.example wants to use your camera and microphone');
  check('site in bold', await p.locator('#prompt-text .psite').textContent() === 'meet.example');
  check('buttons start disabled', await p.locator('#prompt-allow').isDisabled() && await p.locator('#prompt-block').isDisabled());
  await p.locator('#prompt-allow').click({ force: true });
  check('early click sends nothing', last() === undefined);
  await p.waitForTimeout(700);
  // Rendering the same prompt again must not re-arm the delay.
  await p.evaluate((s) => rb.render(s), state({ prompt: prompt() }));
  check('same prompt stays armed', !(await p.locator('#prompt-allow').isDisabled()));
  await p.click('#prompt-allow');
  check('allow msg', last() === JSON.stringify({ cmd: 'permission', id: 7, allow: true }));
  await p.evaluate((s) => rb.render(s), state({ prompt: prompt({ id: 8, site: 'maps.example', text: 'know your location', kinds: ['location'] }) }));
  check('a new prompt is disabled again', await p.locator('#prompt-block').isDisabled());
  await p.waitForTimeout(700);
  await p.click('#prompt-block');
  check('block msg', last() === JSON.stringify({ cmd: 'permission', id: 8, allow: false }));
  await p.evaluate((s) => rb.render(s), state({ prompt: prompt({ id: 9, site: '<b>x</b>' }) }));
  check('site shown as text', await p.locator('#prompt-text .psite').textContent() === '<b>x</b>' && await p.locator('#prompt-text b').count() === 0);
  await p.evaluate((s) => rb.render(s), state());
  check('address back after answer', await p.locator('#address').isVisible() && !(await p.locator('#prompt').isVisible()));
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await b.close();
  if (failed) process.exitCode = 1;
})();
