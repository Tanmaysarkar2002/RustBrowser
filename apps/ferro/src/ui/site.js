  // Shared by the pages that show sites (the shell pastes it in): a coloured
  // letter tile per site, replaced by the site's icon once the shell has it.
  // Expects the page's `send`; the page's `rb.icons` is `receiveIcons`.
  const FAV_COLORS = ['#DCDAF5', '#D4E6D0', '#F3E7B8', '#F6D9C8', '#D6E4F0', '#EBD5E6'];
  const siteIcons = new Map();
  const iconAsks = new Set();
  let iconWanted = [];

  function favColor(host) {
    let h = 0;
    for (const c of host) h = (h * 31 + c.charCodeAt(0)) >>> 0;
    return FAV_COLORS[h % FAV_COLORS.length];
  }

  function letterFor(item) {
    const host = item.host || '';
    const isAddress = /^[\d.:\[\]]+$/.test(host) || host === 'localhost' || !host;
    // For bare addresses (127.0.0.1:8765/images.html), use the page part.
    const name = isAddress ? (item.title || '').replace(/^(localhost|[\d.:\[\]]+)\/?/, '') : host.replace(/^www\./, '');
    const m = name.match(/[\p{L}\p{N}]/u);
    return m ? m[0].toUpperCase() : '•';
  }

  // The key the shell keeps icons under: the host without `www.`.
  const iconSite = (host) => (host || '').toLowerCase().replace(/^www\./, '');

  function paintIcon(el) {
    const icon = siteIcons.get(el.dataset.site);
    el.classList.toggle('has-icon', !!icon);
    el.style.backgroundImage = icon ? `url("${icon}")` : '';
  }

  // Make `el` the tile for `item` ({host, title}): its letter, and its icon
  // when there is one. Asks the shell, once, for icons it has not sent.
  function siteTile(el, item) {
    el.style.backgroundColor = favColor(item.host || item.title || '');
    el.textContent = letterFor(item);
    const site = iconSite(item.host);
    if (!site) return el;
    el.dataset.site = site;
    paintIcon(el);
    askIcon(site);
    return el;
  }

  function askIcon(site) {
    if (siteIcons.has(site) || iconAsks.has(site)) return;
    iconAsks.add(site);
    if (!iconWanted.length) queueMicrotask(() => { send({ cmd: 'icons', sites: iconWanted }); iconWanted = []; });
    iconWanted.push(site);
  }

  // `rb.icons`: icons by site from the shell; `null` forgets them all
  // (history cleared).
  function receiveIcons(icons) {
    if (icons) {
      for (const [site, icon] of Object.entries(icons)) {
        if (typeof icon === 'string' && icon.startsWith('data:image/png;base64,')) siteIcons.set(site, icon);
      }
    } else {
      siteIcons.clear();
      iconAsks.clear();
    }
    document.querySelectorAll('[data-site]').forEach((el) => {
      paintIcon(el);
      askIcon(el.dataset.site);
    });
  }
