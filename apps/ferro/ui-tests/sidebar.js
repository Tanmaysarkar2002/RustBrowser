// Checks the sidebar page on its own in headless Chromium: rendering,
// menus, renaming and drag and drop, by the messages it sends to the core.
// Run: node apps/ferro/ui-tests/sidebar.js   (needs the `playwright` package)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const html = fs.readFileSync(path.join(__dirname, '../src/ui/sidebar.html'), 'utf8').replace('%RB_UI_PREFIX%', 'rb-ui:')
  .replace('/*%RB_SITE_JS%*/', () => fs.readFileSync(path.join(__dirname, '../src/ui/site.js'), 'utf8'));
const tab = (id, title, o = {}) => ({ id, title, host: title.toLowerCase().replace(/ /g, '') + '.com', state: 'hidden', audible: false, saved_fields: 0, pinned: false, keep_awake: false, group: null, ...o });
const state = (o = {}) => ({
  active: 2, url: '', can_back: false, can_forward: false, blocked: 0, shields: false, devtools: false,
  tabs: [tab(1, 'Mail', { pinned: true }), tab(2, 'Rust Docs', { group: 10, state: 'active' }), tab(3, 'Crates', { group: 10 }),
         tab(4, 'News'), tab(5, 'Figma', { group: 11, state: 'frozen' }), tab(6, 'Blog')],
  groups: [{ id: 10, name: 'Rust', color: 1, collapsed: false }, { id: 11, name: '', color: 4, collapsed: true }],
  workspace: 100, workspaces: [{ id: 100, name: 'Main', tabs: 6 }, { id: 101, name: 'Work', tabs: 3 }],
  memory: { bytes: 5e8, system_bytes: 16e9, live: 3, frozen: 1, sleeping: 2, hidden: 2 }, ...o });
(async () => {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: 260, height: 700 }, deviceScaleFactor: 2 });
  const sent = [];
  p.on('console', (m) => { const t = m.text(); if (t.startsWith('rb-ui:')) sent.push(JSON.parse(t.slice(6))); });
  p.on('pageerror', (e) => { console.log('PAGE ERROR', e.message); process.exitCode = 1; });
  await p.setContent(html);
  await p.evaluate((s) => rb.render(s), state());
  const last = () => JSON.stringify(sent.filter((m) => m.cmd !== 'focus_sidebar').pop());
  let failed = 0;
  const check = (name, cond) => {
    if (!cond) failed++;
    console.log((cond ? 'ok   ' : 'FAIL ') + name + (cond ? '' : ' -> ' + last()));
  };
  // Structure
  check('group header rendered', await p.locator('.group-head .gname', { hasText: 'Rust' }).count() === 1);
  check('unnamed group label', await p.locator('.gname.unnamed').textContent() === 'Unnamed group');
  check('collapsed members hidden', !(await p.locator('.tab[data-id="5"]').isVisible()));
  check('workspace chips', await p.locator('.space').count() === 2);
  // Collapse click
  await p.click('.group-head[data-group="10"] .gname');
  check('collapse', last() === JSON.stringify({ cmd: 'collapse_group', group: 10, collapsed: true }));
  // Switch workspace
  await p.click('.space[data-space="101"]');
  check('switch workspace', last() === JSON.stringify({ cmd: 'switch_workspace', workspace: 101 }));
  // Tab menu
  await p.click('.tab[data-id="4"]', { button: 'right' });
  const labels = await p.locator('#menu button').allTextContents();
  check('tab menu items', labels.includes('Add to new group') && labels.includes('Add to Rust') && labels.includes('Add to Unnamed group') && labels.includes('Move to Work'));
  await p.locator('#menu button', { hasText: 'Add to new group' }).click();
  check('new group msg', last() === JSON.stringify({ cmd: 'new_group', tab: 4 }));
  // Core answers with a new group: rename field opens.
  const s2 = state();
  s2.groups.push({ id: 12, name: '', color: 2, collapsed: false });
  s2.tabs[3].group = 12;
  await p.evaluate((s) => rb.render(s), s2);
  check('rename field opens for new group', await p.locator('input.rename').count() === 1);
  await p.keyboard.type('Reading');
  await p.keyboard.press('Enter');
  check('rename msg', last() === JSON.stringify({ cmd: 'rename_group', group: 12, name: 'Reading' }));
  // Group menu, colour
  await p.click('.group-head[data-group="10"]', { button: 'right' });
  await p.click('#menu .swatch[aria-label="Green"]');
  check('colour msg', last() === JSON.stringify({ cmd: 'group_color', group: 10, color: 4 }));
  // Drag News(4) above Crates(3) -> into group 10 before 3
  await p.evaluate((s) => rb.render(s), state());
  await p.dragAndDrop('.tab[data-id="4"]', '.tab[data-id="3"]', { targetPosition: { x: 50, y: 4 } });
  check('drag into group', last() === JSON.stringify({ cmd: 'move_tab', tab: 4, before: 3, group: 10 }));
  // Drag Crates(3) to bottom half of Blog(6) -> end, ungrouped
  await p.dragAndDrop('.tab[data-id="3"]', '.tab[data-id="6"]', { targetPosition: { x: 50, y: 30 } });
  check('drag out to end', last() === JSON.stringify({ cmd: 'move_tab', tab: 3, before: null, group: null }));
  // Drag Blog onto Work chip
  await p.dragAndDrop('.tab[data-id="6"]', '.space[data-space="101"]');
  check('drag to workspace', last() === JSON.stringify({ cmd: 'move_to_workspace', tab: 6, workspace: 101 }));
  // Drag News onto pinned grid
  await p.dragAndDrop('.tab[data-id="4"]', '.pin[data-id="1"]');
  check('drag to pin', last() === JSON.stringify({ cmd: 'pin', tab: 4, pinned: true }));
  // Workspace delete asks first
  await p.click('.space[data-space="101"]', { button: 'right' });
  await p.locator('#menu button', { hasText: 'Delete workspace…' }).click();
  check('delete confirm shown', (await p.locator('#menu .note').textContent()).includes('close its 3 tabs'));
  const n = sent.length;
  await p.locator('#menu button', { hasText: 'Cancel' }).click();
  check('cancel sends nothing', sent.length === n);
  // New workspace -> rename
  await p.click('#add-space');
  check('new workspace msg', last() === JSON.stringify({ cmd: 'new_workspace' }));
  const s3 = state({ workspace: 102, workspaces: [...state().workspaces, { id: 102, name: 'Space 3', tabs: 1 }], tabs: [tab(9, 'New tab', { state: 'active' })], groups: [], active: 9 });
  await p.evaluate((s) => rb.render(s), s3);
  check('rename field for new workspace', await p.locator('#space-name input.rename').count() === 1);
  await p.keyboard.type('Travel'); await p.keyboard.press('Enter');
  check('workspace rename msg', last() === JSON.stringify({ cmd: 'rename_workspace', workspace: 102, name: 'Travel' }));
  // Workspace colour and icon
  await p.evaluate((s) => rb.render(s), state());
  await p.click('.space[data-space="101"]', { button: 'right' });
  check('workspace colour marks default', await p.locator('#menu .swatch.on').getAttribute('aria-label') === 'Green');
  await p.click('#menu .swatch[aria-label="Purple"]');
  check('workspace colour msg', last() === JSON.stringify({ cmd: 'workspace_style', workspace: 101, color: 4, icon: null }));
  await p.click('.space[data-space="101"]', { button: 'right' });
  await p.click('#menu .icons button[aria-label="Icon 📚"]');
  check('workspace icon msg', last() === JSON.stringify({ cmd: 'workspace_style', workspace: 101, color: 1, icon: '📚' }));
  await p.evaluate((s) => rb.render(s), state({ workspaces: [{ id: 100, name: 'Main', tabs: 6 }, { id: 101, name: 'Work', tabs: 3, color: 4, icon: '📚' }] }));
  check('chip shows icon', await p.locator('.space[data-space="101"] .mark').textContent() === '📚');
  check('chip uses colour', await p.locator('.space[data-space="101"] .mark').evaluate((e) => getComputedStyle(e).backgroundColor) === 'rgb(123, 82, 199)');
  await p.click('.space[data-space="101"]', { button: 'right' });
  await p.click('#menu .icons button.letter');
  check('icon back to letter', last() === JSON.stringify({ cmd: 'workspace_style', workspace: 101, color: 4, icon: null }));
  // Keyboard: group header Enter toggles
  await p.evaluate((s) => rb.render(s), state());
  await p.focus('.tab[data-id="2"]');
  await p.keyboard.press('ArrowUp');
  await p.keyboard.press('Enter');
  check('keyboard collapse', last() === JSON.stringify({ cmd: 'collapse_group', group: 10, collapsed: true }));
  // Private window: badge and note, and the main window shows neither.
  check('no private badge in the main window', !(await p.locator('#private-badge').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ private: true }));
  check('private badge and note', await p.locator('#private-badge').isVisible() && await p.locator('#private-note').isVisible());
  check('private tint', await p.evaluate(() => getComputedStyle(document.body).backgroundColor) === 'rgb(228, 224, 238)');
  await p.evaluate((s) => rb.render(s), state());
  check('main window again', !(await p.locator('#private-badge').isVisible()));
  // Downloads: hidden when empty, rows newest first, cancel and show-in-folder.
  check('no downloads panel when empty', !(await p.locator('#downloads').isVisible()));
  await p.evaluate((s) => rb.render(s), state({ downloads: [
    { id: 1, name: 'report.pdf', site: 'a.example', started: 1, received: 200000, total: 200000, state: 'done' },
    { id: 2, name: 'big video.mp4', site: 'a.example', started: 2, received: 5e6, total: 2e7, state: 'progress' },
    { id: 3, name: '<img src=x onerror=alert(1)>.zip', site: '', started: 3, received: 10, total: null, state: 'progress' },
    { id: 4, name: 'paused.iso', site: '', started: 4, received: 10, total: 40, state: 'paused' },
    { id: 5, name: 'broken.bin', site: '', started: 5, received: 10, total: 40, state: 'failed' },
  ] }));
  check('downloads panel shown', await p.locator('#downloads').isVisible());
  const names = await p.locator('.dl .name').allTextContents();
  check('newest first, names as text', names[2] === '<img src=x onerror=alert(1)>.zip' && names[4] === 'report.pdf' && await p.locator('.dl img').count() === 0);
  check('progress text', (await p.locator('.dl.progress .sub').nth(1).textContent()).includes(' of '));
  const w = await p.locator('.dl.progress .prog span').nth(1).evaluate((e) => e.style.width);
  check('progress bar width', w === '25%');
  check('unknown size bar', await p.locator('.dl.progress .prog.unknown').count() === 1);
  await p.locator('.dl.progress').nth(1).locator('button[aria-label="Cancel download"]').click();
  check('cancel msg', last() === JSON.stringify({ cmd: 'download', id: 2, action: 'cancel' }));
  await p.locator('.dl.progress').nth(1).locator('button[aria-label="Pause download"]').click();
  check('pause msg', last() === JSON.stringify({ cmd: 'download', id: 2, action: 'pause' }));
  await p.locator('.dl.paused button[aria-label="Resume download"]').click();
  check('resume msg', last() === JSON.stringify({ cmd: 'download', id: 4, action: 'resume' }));
  check('paused text', (await p.locator('.dl.paused .sub').textContent()).startsWith('Paused'));
  await p.locator('.dl.failed button').click();
  check('retry msg', last() === JSON.stringify({ cmd: 'download', id: 5, action: 'retry' }));
  await p.locator('.dl.done button').click();
  check('show in folder msg', last() === JSON.stringify({ cmd: 'download', id: 1, action: 'show' }));
  await p.click('#dl-all');
  check('open downloads page msg', last() === JSON.stringify({ cmd: 'downloads' }));
  await p.click('#dl-clear');
  check('clear msg', last() === JSON.stringify({ cmd: 'clear_downloads' }));
  await p.evaluate((s) => rb.render(s), state({ downloads: [{ id: 2, name: 'a', site: '', started: 1, received: 1, total: 2, state: 'progress' }] }));
  check('no clear while only running', !(await p.locator('#dl-clear').isVisible()));
  check('logo, not the name, at the top', (await p.locator('.brand').innerText()).trim() === '' && (await p.locator('.brand #main-menu .logo').count()) === 1);
  check('no separate menu button', (await p.locator('.brand-row .icon-btn[aria-haspopup]').count()) === 0);
  // The menu button: everything the shortcuts do, with the shortcut shown.
  await p.evaluate((s) => rb.render(s), state({ bookmarked: false }));
  await p.click('#main-menu');
  const menuLabels = await p.locator('#menu button').allTextContents();
  check('menu lists the library and windows', ['New tab', 'Private window', 'History', 'Bookmarks', 'Downloads', 'Bookmark this page', 'Developer tools']
    .every((l) => menuLabels.some((t) => t.startsWith(l))));
  check('menu shows shortcuts', (await p.locator('#menu button', { hasText: 'History' }).locator('.hint').textContent()) === 'Ctrl H');
  check('menu focus on first item', await p.evaluate(() => document.activeElement.textContent.startsWith('New tab')));
  check('menu ends with Settings', (await p.locator('#menu button').last().textContent()).startsWith('Settings'));
  await p.locator('#menu button', { hasText: 'History' }).click();
  check('history msg', last() === JSON.stringify({ cmd: 'library', view: 'history' }));
  check('menu closes after a choice', !(await p.locator('#menu').isVisible()));
  await p.click('#main-menu');
  await p.locator('#menu button', { hasText: 'Private window' }).click();
  check('private window msg', last() === JSON.stringify({ cmd: 'new_private_window' }));
  await p.click('#main-menu');
  await p.locator('#menu button', { hasText: 'Settings' }).click();
  check('settings msg', last() === JSON.stringify({ cmd: 'settings' }));
  await p.evaluate((s) => rb.render(s), state({ bookmarked: null, active: null }));
  await p.click('#main-menu');
  const plain = await p.locator('#menu button').allTextContents();
  check('no bookmark or devtools without a web page', !plain.some((t) => t.startsWith('Bookmark this') || t.startsWith('Developer')));
  const reopenOff = p.locator('#menu button', { hasText: 'Reopen closed tab' });
  check('reopen listed but greyed out with nothing closed', (await reopenOff.count()) === 1 && await reopenOff.isDisabled());
  await p.keyboard.press('Escape');
  await p.evaluate((s) => rb.render(s), state({ can_reopen: true }));
  await p.click('#main-menu');
  await p.locator('#menu button', { hasText: 'Reopen closed tab' }).click();
  check('reopen msg', last() === JSON.stringify({ cmd: 'reopen_tab' }));
  await p.click('#main-menu');
  await p.keyboard.press('Escape');
  check('Esc closes the menu', !(await p.locator('#menu').isVisible()));
  await p.click('#main-menu', { button: 'right' });
  check('right-click on the logo opens the menu', await p.locator('#menu').isVisible() && (await p.locator('#menu button').first().textContent()).startsWith('New tab'));
  await p.keyboard.press('Escape');
  await p.evaluate((s) => rb.render(s), state({ bookmarked: true }));
  await p.click('#main-menu');
  await p.screenshot({ path: process.env.SHOT || '/dev/null' }).catch(() => {});
  await b.close();
  if (failed) process.exitCode = 1;
})();
