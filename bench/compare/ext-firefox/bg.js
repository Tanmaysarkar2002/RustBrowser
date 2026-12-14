// Firefox counterpart of ../ext: lets the driver call browser.tabs.discard
// (what Firefox's own tab unloading does). WebDriver BiDi cannot reach an
// extension, so the driver asks through the active tab's address:
//   #rb-discard              discard every background tab
//   #rb-activate=<url>       bring the tab showing <url> to the front
// The answer goes back the same way: the hash becomes #rb-done=<json>.
browser.tabs.onUpdated.addListener(async (id, change) => {
  const m = (change.url || '').match(/#rb-(discard|activate=(.*))$/);
  if (!m) return;
  const base = change.url.slice(0, change.url.indexOf('#'));
  let out;
  if (m[1] === 'discard') {
    out = [];
    for (const t of await browser.tabs.query({})) if (!t.active) {
      try { await browser.tabs.discard(t.id); out.push(t.title); } catch (e) { out.push('ERR ' + e.message); }
    }
  } else {
    const url = decodeURIComponent(m[2]);
    const [t] = (await browser.tabs.query({})).filter((x) => x.url === url);
    if (t) await browser.tabs.update(t.id, { active: true });
    out = !!t;
  }
  await browser.tabs.update(id, { url: base + '#rb-done=' + encodeURIComponent(JSON.stringify(out)) });
});
