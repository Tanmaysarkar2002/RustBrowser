// Run: node apps/ferro/ui-tests/snapshot.js   (needs the `playwright` package)
// Exercises the engine's CDP flow (watcher in an isolated world, frame tree,
// isolated world, evaluate) and the restore script, in headless Chromium.
const { chromium } = require('playwright');
const fs = require('fs');
const src = fs.readFileSync(require('path').join(__dirname, '../../../crates/rb-engine-cef/src/snapshot.rs'), 'utf8');
// The scripts are read straight from the Rust source, so this tests what ships.
const raw = (name) => src.match(new RegExp('const ' + name + ': &str = r#"([\\s\\S]*?)"#;'))[1];
const WATCH = raw('WATCH_JS'), SNAP = raw('SNAPSHOT_JS').replace('MAX_DEPTH', '4'), RESTORE = raw('RESTORE_JS');
const pages = {
  'http://a.test/editor.html': `<!doctype html><title>e</title><input id=t><div id=ed contenteditable><p>Hello</p></div>
    <div id=other contenteditable><p>Untouched</p></div>
    <iframe id=same src="http://a.test/inner.html"></iframe><iframe id=cross src="http://b.test/inner.html"></iframe>`,
  'http://a.test/inner.html': `<!doctype html><textarea id=ta></textarea><div id=ied contenteditable>x</div>`,
  'http://b.test/inner.html': `<!doctype html><textarea id=ta></textarea>`,
};
let failed = 0;
const check = (name, ok, extra = '') => { if (!ok) failed++; console.log((ok ? 'ok   ' : 'FAIL ') + name + (ok ? '' : ' ' + extra)); };
(async () => {
  const b = await chromium.launch();
  const ctx = await b.newContext();
  await ctx.route('**/*', (r) => pages[r.request().url()] ? r.fulfill({ contentType: 'text/html', body: pages[r.request().url()] }) : r.abort());
  const p = await ctx.newPage();
  const cdp = await ctx.newCDPSession(p);
  await cdp.send('Page.enable');
  await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: WATCH, worldName: 'ferro-forms', runImmediately: true });
  await p.goto('http://a.test/editor.html');
  await p.fill('#t', 'title');
  await p.click('#ed p'); await p.keyboard.press('End'); await p.keyboard.type(' world');
  await p.keyboard.press('Enter'); await p.keyboard.type('Second line');
  const same = p.frameLocator('#same');
  await same.locator('#ta').fill('in frame');
  await same.locator('#ied').click(); await p.keyboard.press('End'); await p.keyboard.type('yz');
  await p.frameLocator('#cross').locator('#ta').fill('secret cross');
  check('page cannot see the watcher', await p.evaluate(() => !(Symbol.for('ferro.edited') in window)));
  const tree = await cdp.send('Page.getFrameTree');
  const world = await cdp.send('Page.createIsolatedWorld', { frameId: tree.frameTree.frame.id, worldName: 'ferro-forms', grantUniveralAccess: false });
  const world2 = await cdp.send('Page.createIsolatedWorld', { frameId: tree.frameTree.frame.id, worldName: 'ferro-forms', grantUniveralAccess: false });
  const res = await cdp.send('Runtime.evaluate', { expression: SNAP, contextId: world.executionContextId, returnByValue: true });
  if (res.exceptionDetails) console.log(JSON.stringify(res.exceptionDetails));
  const json = res.result.value; const snap = JSON.parse(json);
  console.log(snap.fields.map((f) => (f.frame ? f.frame.join('/') + ' :: ' : '') + f.path + ' [' + f.type + '] = ' + JSON.stringify(f.value)).join('\n'));
  check('editor captured', snap.fields.some((f) => f.path === '#ed' && f.value.includes('Second line')));
  check('untouched editor skipped', !snap.fields.some((f) => f.path === '#other'));
  check('same-origin frame field', snap.fields.some((f) => f.path === '#ta' && f.value === 'in frame' && f.frame.length === 1));
  check('same-origin frame editor', snap.fields.some((f) => f.path === '#ied' && f.value === 'xyz'));
  check('cross-origin frame skipped', !json.includes('secret cross'));
  // Same world again (the watcher's state is visible to it)?
  const res2 = await cdp.send('Runtime.evaluate', { expression: SNAP, contextId: world2.executionContextId, returnByValue: true });
  check('second createIsolatedWorld finds the same world', JSON.parse(res2.result.value).fields.length === snap.fields.length, `${world.executionContextId} vs ${world2.executionContextId}`);

  // Restore into a fresh load.
  const p2 = await ctx.newPage();
  await p2.goto('http://a.test/editor.html');
  await p2.waitForTimeout(200);
  await p2.evaluate(`(${RESTORE})(${json})`);
  await p2.waitForTimeout(300);
  const got = await p2.evaluate(() => ({ t: t.value, ed: ed.innerHTML, other: other.innerHTML,
    ta: same.contentDocument.querySelector('#ta').value, ied: same.contentDocument.querySelector('#ied').innerHTML, active: document.activeElement.localName }));
  console.log('restored', JSON.stringify(got));
  check('editor restored', got.ed.includes('Hello world') && got.ed.includes('Second line'));
  check('frame restored', got.ta === 'in frame' && got.ied === 'xyz');
  check('focus not stolen', got.active === 'body');

  // Hostile HTML is cleaned.
  const evil = { url: 'http://a.test/editor.html', scrollX: 0, scrollY: 0, fields: [{ path: '#ed', tag: 'div', type: 'contenteditable', name: '',
    value: '<img src=x onerror="window.pwned=1"><script>window.pwned=2<\/script><a href="javascript:window.pwned=3">js</a><a href="https://ok.test/">ok</a><b onclick="x()" style="color:red">bold</b><svg onload="window.pwned=4"></svg><p>kept</p>' }] };
  const p3 = await ctx.newPage(); await p3.goto('http://a.test/editor.html');
  await p3.evaluate(`(${RESTORE})(${JSON.stringify(evil)})`);
  await p3.waitForTimeout(300);
  const e = await p3.evaluate(() => ({ html: ed.innerHTML, pwned: window.pwned }));
  console.log('cleaned', e.html);
  check('no script ran', e.pwned === undefined);
  check('dangerous markup removed', !/img|script|svg|onclick|onerror|javascript|style/.test(e.html));
  check('safe markup kept', e.html.includes('href="https://ok.test/"') && e.html.includes('<b>bold</b>') && e.html.includes('<p>kept</p>'));
  await b.close();
  process.exitCode = failed ? 1 : 0;
})();
