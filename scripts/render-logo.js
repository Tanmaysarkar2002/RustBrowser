// Render Ferro's logo (apps/ferro/assets/logo.svg) to the PNGs the window
// icon uses and to ferro.ico for the Windows host executable.
//
//   node scripts/render-logo.js
//
// Needs Playwright with Chromium. Run it after changing logo.svg and commit
// the results.

const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const dir = path.join(__dirname, '..', 'apps', 'ferro', 'assets');
const svg = fs.readFileSync(path.join(dir, 'logo.svg'), 'utf8');
const PNG_SIZES = [16, 32, 128, 256]; // apps/ferro/src/brand.rs
const ICO_SIZES = [16, 24, 32, 48, 64, 128, 256];
// At these sizes and below the atomic number would be a smudge: leave it out.
const NO_NUMBER_UP_TO = 32;

// An .ico holding PNG images (Windows Vista and later read these).
function ico(pngs) {
  const header = Buffer.alloc(6 + 16 * pngs.length);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2); // icon
  header.writeUInt16LE(pngs.length, 4);
  let offset = header.length;
  pngs.forEach(({ size, data }, i) => {
    const e = 6 + 16 * i;
    header.writeUInt8(size % 256, e); // 256 is written as 0
    header.writeUInt8(size % 256, e + 1);
    header.writeUInt16LE(1, e + 4); // planes
    header.writeUInt16LE(32, e + 6); // bits per pixel
    header.writeUInt32LE(data.length, e + 8);
    header.writeUInt32LE(offset, e + 12);
    offset += data.length;
  });
  return Buffer.concat([header, ...pngs.map((p) => p.data)]);
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  const pngs = [];
  for (const size of ICO_SIZES) {
    await page.setViewportSize({ width: size, height: size });
    await page.setContent(
      `<style>html,body{margin:0;background:transparent}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`,
    );
    if (size <= NO_NUMBER_UP_TO) await page.evaluate(() => document.getElementById('ferro-number').remove());
    const data = await page.screenshot({ omitBackground: true });
    pngs.push({ size, data });
    if (PNG_SIZES.includes(size)) fs.writeFileSync(path.join(dir, `logo-${size}.png`), data);
  }
  fs.writeFileSync(path.join(dir, 'ferro.ico'), ico(pngs));
  await browser.close();
  console.log(`wrote ${PNG_SIZES.length} PNGs and ferro.ico to ${dir}`);
})();
