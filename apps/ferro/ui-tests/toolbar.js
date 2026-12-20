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
  // Downloads button: hidden until there is a download; ring and dot.
  check('no downloads button at first', !(await p.locator('#downloads').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ downloads_button: { any: true, running: 2, progress: 0.5, unseen: false } }));
  check('downloads button shows', await p.locator('#downloads').isVisible());
  check('ring shows progress', await p.locator('#downloads').evaluate((e) => e.classList.contains('running') && !e.classList.contains('unknown')));
  check('ring half full', Math.abs(parseFloat(await p.locator('#dl-ring').evaluate((e) => e.style.strokeDashoffset)) - Math.PI * 11) < 0.1);
  check('button label', await p.locator('#downloads').getAttribute('aria-label') === '2 downloads running, 50%');
  await p.click('#downloads');
  check('downloads msg', JSON.stringify(sent.pop()) === JSON.stringify({ cmd: 'downloads' }));
  await p.evaluate((s) => rb.render(s), state({ downloads_open: true, downloads_button: { any: true, running: 0, progress: null, unseen: true } }));
  check('pressed while open, dot for unseen', await p.locator('#downloads').getAttribute('aria-pressed') === 'true'
    && await p.locator('#downloads .dot').isVisible());
  // Bookmark star: hidden for pages that cannot be bookmarked.
  await p.evaluate((s) => rb.render(s), state());
  check('no star without a web page', !(await p.locator('#star').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ bookmarked: false }));
  check('star shows, not pressed', await p.locator('#star').isVisible() && await p.locator('#star').getAttribute('aria-pressed') === 'false');
  await p.click('#star');
  check('bookmark msg', JSON.stringify(sent.pop()) === JSON.stringify({ cmd: 'bookmark' }));
  check('clicking the star does not navigate', !sent.some((m) => m.cmd === 'navigate'));
  await p.evaluate((s) => rb.render(s), state({ bookmarked: true }));
  check('star pressed when bookmarked', await p.locator('#star').getAttribute('aria-pressed') === 'true'
    && await p.locator('#star').getAttribute('aria-label') === 'Remove bookmark');
  // Close warning: replaces the address, delayed buttons.
  await p.evaluate((s) => rb.render(s), state({ close_warning: 2, prompt: prompt({ id: 20 }) }));
  check('close warning shown over a prompt', await p.locator('#closewarn').isVisible() && !(await p.locator('#prompt').isVisible()) && !(await p.locator('#address').isVisible()));
  check('close warning text', await p.locator('#closewarn-text').textContent() === '2 downloads are still running. Closing the window cancels them.');
  check('close warning starts disabled', await p.locator('#closewarn-close').isDisabled());
  await p.waitForTimeout(700);
  await p.click('#closewarn-close');
  check('close msg', JSON.stringify(sent.pop()) === JSON.stringify({ cmd: 'close_warning', close: true }));
  await p.click('#closewarn-keep');
  check('keep msg', JSON.stringify(sent.pop()) === JSON.stringify({ cmd: 'close_warning', close: false }));
  const secLabel = () => p.locator('#security svg').getAttribute('aria-label');
  await p.evaluate((s) => rb.render(s), state({ secure: true }));
  check('lock on a secure page', (await secLabel()).startsWith('Connection is secure'));
  await p.evaluate((s) => rb.render(s), state({ secure: false }));
  check('no lock on an https error page', (await secLabel()).startsWith('Not secure'));
  await p.evaluate((s) => rb.render(s), state({ url: 'http://plain.example/', secure: false }));
  check('http is not secure', (await secLabel()).includes('not using HTTPS'));
  await p.evaluate((s) => rb.render(s), state({ zoom: 100 }));
  check('no zoom pill at 100%', !(await p.locator('#zoom').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ zoom: 125 }));
  check('zoom pill shows the level', await p.locator('#zoom').isVisible() && await p.locator('#zoom').textContent() === '125%');
  await p.click('#zoom');
  check('zoom pill resets', JSON.stringify(sent.pop()) === JSON.stringify({ cmd: 'zoom_reset' }));
  await p.evaluate((s) => rb.render(s), state());
  check('warning gone', !(await p.locator('#closewarn').isVisible()) && await p.locator('#address').isVisible());
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await b.close();
  if (failed) process.exitCode = 1;
})();
