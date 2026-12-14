// The benchmark session, shared by chrome-run.js (Playwright) and
// firefox-run.js (Puppeteer): both libraries' pages and frames take these
// calls alike.
const fs = require('fs');

const U = 'http://127.0.0.1:8765';
const URLS = ['https://github.com/rust-lang/rust', 'https://www.youtube.com/watch?v=jNQXAC9IVRw',
  'https://gitlab.com/explore/projects', 'https://tanmaysarkar.dev', `${U}/editor.html`, `${U}/form.html`, `${U}/article.html`];
// Reopened after the discard to see what survived.
const CHECKED = [`${U}/editor.html`, `${U}/form.html`];
// How long each phase lasts; Ferro's steps (ferro-steps.txt) use the same.
const PER_TAB_MS = 12000;
const IDLE_MS = 150000; // the wall-clock gap Ferro needs for its timed discards
const AFTER_DISCARD_MS = 35000;
const SETTLED_MS = 30000;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const marker = (file) => (m) => fs.appendFileSync(file, `${m} ${Date.now() / 1000}\n`);

// Type into the editor and form pages, as in ferro-steps.txt.
async function typeInto(p, url) {
  if (url.endsWith('editor.html')) {
    await p.click('#ed p'); await p.keyboard.press('End'); await p.keyboard.type(' pack warm layers.');
    await p.keyboard.press('Enter'); await p.keyboard.type('Permit for Nubra.');
    const frame = await (await p.$('#same')).contentFrame();
    await frame.type('#ta', 'Frame notes');
    await frame.click('#fed'); await p.keyboard.press('End'); await p.keyboard.type(', edited');
  }
  if (url.endsWith('form.html')) {
    await p.type('#t', 'Trip to Ladakh'); await p.type('#n', 'Day 1: Leh, acclimatise. Day 2: Khardung La.');
  }
}

// What survived, read in a reopened page (runs in the page).
function readBack() {
  const frame = document.querySelector('#same')?.contentDocument;
  return {
    editor: document.querySelector('#ed')?.innerText, frameText: frame?.querySelector('#ta')?.value,
    frameEditor: frame?.querySelector('#fed')?.innerText,
    title: document.querySelector('#t')?.value, notes: document.querySelector('#n')?.value,
    canGoBack: history.length > 1,
  };
}

module.exports = { URLS, CHECKED, PER_TAB_MS, IDLE_MS, AFTER_DISCARD_MS, SETTLED_MS, sleep, marker, typeInto, readBack };
