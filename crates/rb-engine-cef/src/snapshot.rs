//! Form and scroll snapshots for discarded tabs. Pure: no CEF types.
//!
//! Discarding a tab closes its renderer. Spike S2 found that loses whatever
//! the user typed, and the page is never told (`document.wasDiscarded` stays
//! false), so it cannot save anything itself. Before closing, the engine runs
//! [`SNAPSHOT_JS`] in the page over CDP (`Runtime.evaluate`). When the tab is
//! restored it runs [`restore_script`] once the page has loaded.
//!
//! What is captured: fields the user changed (value differs from the
//! page's default), checkbox/radio state, select choices, and scroll. What is
//! never captured: passwords, hidden and file inputs, fields marked as card
//! data or one-time codes (`autocomplete`), and values that look like card
//! numbers. Rich-text editors (`contenteditable`) are captured as HTML when
//! the user typed into them, and fields in same-origin iframes are included.
//! Cross-origin iframes are not: their documents cannot be read from here.
//!
//! The watcher and the snapshot run in an isolated world ([`WORLD`]), so the
//! page can neither see them nor change what they return. The restore runs in
//! the page's world (frameworks must see the change); it inserts editor HTML
//! only after passing it through an allowlist sanitizer. The result is
//! parsed strictly and size-capped here, and only applied back to the same page.

use rb_core::PageSnapshot;
use serde::{Deserialize, Serialize};

/// Largest snapshot accepted. A bigger one aborts the discard (the page is
/// kept) instead of dropping the user's text.
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

/// The isolated world the engine's own page scripts run in. The page cannot
/// see its globals or listeners, so the watcher below is not a way for sites
/// to detect Ferro, and the page cannot change what the snapshot returns.
pub const WORLD: &str = "ferro-forms";

/// Installed in [`WORLD`] of every frame on every new document
/// (`Page.addScriptToEvaluateOnNewDocument`). Remembers which rich-text
/// editors (`contenteditable`) the user typed into: unlike a form field, an
/// editor has no default value to compare against.
pub const WATCH_JS: &str = r#"(() => {
  const key = Symbol.for('ferro.edited');
  if (window[key]) return;
  const edited = new Set();
  window[key] = edited;
  addEventListener('input', (ev) => {
    let e = ev.target && (ev.target.nodeType === 1 ? ev.target : ev.target.parentElement);
    if (!e || !e.isContentEditable) return;
    const body = e.ownerDocument.body;
    while (e !== body && e.parentElement && e.parentElement.isContentEditable) e = e.parentElement;
    edited.add(e);
  }, true);
})()"#;

/// Evaluated in [`WORLD`] of the main frame. Returns the snapshot as a JSON
/// string. Same-origin iframes are included (to [`MAX_FRAME_DEPTH`]); a
/// cross-origin iframe cannot be read from here and is skipped.
pub const SNAPSHOT_JS: &str = r#"(() => {
  const skipTypes = new Set(['password', 'hidden', 'file', 'submit', 'button', 'reset', 'image']);
  const skipAutocomplete = /(^|\s)(cc-[a-z-]+|one-time-code|current-password|new-password)(\s|$)/i;
  const looksLikeCard = (v) => {
    const d = v.replace(/[\s-]/g, '');
    if (!/^\d{13,19}$/.test(d)) return false;
    let sum = 0;
    for (let i = 0; i < d.length; i++) {
      let n = +d[d.length - 1 - i];
      if (i % 2) { n *= 2; if (n > 9) n -= 9; }
      sum += n;
    }
    return sum % 10 === 0;
  };
  const path = (el) => {
    const doc = el.ownerDocument;
    if (el.id && doc.querySelectorAll('#' + CSS.escape(el.id)).length === 1) {
      return '#' + CSS.escape(el.id);
    }
    const parts = [];
    for (let e = el; e && e !== doc.documentElement; e = e.parentElement) {
      let i = 1;
      for (let s = e.previousElementSibling; s; s = s.previousElementSibling) {
        if (s.localName === e.localName) i++;
      }
      parts.unshift(e.localName + ':nth-of-type(' + i + ')');
    }
    return ['html'].concat(parts).join(' > ');
  };
  const fields = [];
  const scan = (doc, win, frame) => {
    for (const el of doc.querySelectorAll('input, textarea, select')) {
      const type = (el.type || '').toLowerCase();
      if (el.disabled || skipTypes.has(type) || skipAutocomplete.test(el.autocomplete || '')) continue;
      const f = { path: path(el), tag: el.localName, type: type, name: el.name || '' };
      if (frame.length) f.frame = frame;
      if (type === 'checkbox' || type === 'radio') {
        if (el.checked === el.defaultChecked) continue;
        f.checked = el.checked;
      } else if (el.localName === 'select') {
        const opts = Array.from(el.options);
        const chosen = opts.flatMap((o, i) => (o.selected ? [i] : []));
        const initial = opts.flatMap((o, i) => (o.defaultSelected ? [i] : []));
        if (!el.multiple && initial.length === 0 && opts.length) initial.push(0);
        if (chosen.join() === initial.join()) continue;
        f.selected = chosen;
      } else {
        if (el.value === el.defaultValue || looksLikeCard(el.value)) continue;
        f.value = el.value;
      }
      fields.push(f);
    }
    for (const el of (win && win[Symbol.for('ferro.edited')]) || []) {
      if (!el.isConnected || !el.isContentEditable || el.ownerDocument !== doc) continue;
      if (looksLikeCard(el.innerText || '')) continue;
      const f = { path: path(el), tag: el.localName, type: 'contenteditable', name: '', value: el.innerHTML };
      if (frame.length) f.frame = frame;
      fields.push(f);
    }
    if (frame.length >= MAX_DEPTH) return;
    for (const el of doc.querySelectorAll('iframe, frame')) {
      let child = null;
      try { child = el.contentDocument; } catch (e) {}
      if (child) scan(child, el.contentWindow, frame.concat([path(el)]));
    }
  };
  scan(document, window, []);
  return JSON.stringify({ url: location.href, scrollX: scrollX, scrollY: scrollY, fields: fields });
})()"#;

/// How deep into nested iframes snapshots go.
pub const MAX_FRAME_DEPTH: usize = 4;

/// The snapshot script, with [`MAX_FRAME_DEPTH`] filled in.
pub fn snapshot_js() -> String {
    SNAPSHOT_JS.replace("MAX_DEPTH", &MAX_FRAME_DEPTH.to_string())
}

/// CDP parameters that install [`WATCH_JS`] in every frame of a tab.
pub fn watch_params() -> serde_json::Value {
    serde_json::json!({ "source": WATCH_JS, "worldName": WORLD, "runImmediately": true })
}

/// The main frame's DevTools id, from a `Page.getFrameTree` reply.
pub fn main_frame_id(reply: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(reply).ok()?;
    Some(
        v.get("frameTree")?
            .get("frame")?
            .get("id")?
            .as_str()?
            .to_owned(),
    )
}

/// CDP parameters that make (or find) [`WORLD`] in a frame.
pub fn world_params(frame_id: &str) -> serde_json::Value {
    serde_json::json!({ "frameId": frame_id, "worldName": WORLD, "grantUniveralAccess": false })
}

/// The execution context id from a `Page.createIsolatedWorld` reply.
pub fn world_context(reply: &[u8]) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(reply).ok()?;
    v.get("executionContextId")?.as_i64()
}

/// CDP parameters that run the snapshot in that context.
pub fn evaluate_params(context_id: i64) -> serde_json::Value {
    serde_json::json!({ "expression": snapshot_js(), "contextId": context_id, "returnByValue": true })
}

/// A snapshot as the page reports it. `deny_unknown_fields` and the typed
/// fields reject anything else a page might return.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormState {
    url: String,
    #[serde(rename = "scrollX")]
    scroll_x: f64,
    #[serde(rename = "scrollY")]
    scroll_y: f64,
    fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    path: String,
    tag: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<Vec<u32>>,
    /// Paths of the iframes the field is in, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    frame: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// The script threw, or CDP returned something unexpected.
    Evaluate(String),
    TooLarge(usize),
    Invalid(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::Evaluate(e) => write!(f, "snapshot script failed: {e}"),
            SnapshotError::TooLarge(n) => write!(f, "snapshot too large ({n} bytes)"),
            SnapshotError::Invalid(e) => write!(f, "invalid snapshot: {e}"),
        }
    }
}

/// The reply to `Runtime.evaluate` (`returnByValue`) of [`SNAPSHOT_JS`].
#[derive(Deserialize)]
struct EvaluateReply {
    result: Option<RemoteObject>,
    #[serde(rename = "exceptionDetails")]
    exception: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RemoteObject {
    value: Option<serde_json::Value>,
}

/// Turn the CDP reply into a snapshot, or say why it cannot be trusted.
pub fn parse_evaluate_reply(reply: &[u8]) -> Result<PageSnapshot, SnapshotError> {
    if reply.len() > MAX_SNAPSHOT_BYTES * 2 {
        return Err(SnapshotError::TooLarge(reply.len()));
    }
    let reply: EvaluateReply =
        serde_json::from_slice(reply).map_err(|e| SnapshotError::Evaluate(e.to_string()))?;
    if let Some(exception) = reply.exception {
        let text = exception
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("exception")
            .to_owned();
        return Err(SnapshotError::Evaluate(text));
    }
    let Some(serde_json::Value::String(json)) = reply.result.and_then(|r| r.value) else {
        return Err(SnapshotError::Evaluate("no string result".into()));
    };
    parse_page_json(&json)
}

fn parse_state(json: &str) -> Result<FormState, SnapshotError> {
    if json.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooLarge(json.len()));
    }
    let state: FormState =
        serde_json::from_str(json).map_err(|e| SnapshotError::Invalid(e.to_string()))?;
    if !(state.scroll_x.is_finite() && state.scroll_y.is_finite()) {
        return Err(SnapshotError::Invalid("scroll is not finite".into()));
    }
    if state.fields.iter().any(|f| f.frame.len() > MAX_FRAME_DEPTH) {
        return Err(SnapshotError::Invalid("frames nested too deep".into()));
    }
    Ok(state)
}

fn parse_page_json(json: &str) -> Result<PageSnapshot, SnapshotError> {
    let state = parse_state(json)?;
    let data = serde_json::to_string(&state).map_err(|e| SnapshotError::Invalid(e.to_string()))?;
    Ok(PageSnapshot {
        url: state.url,
        fields: state.fields.len(),
        data,
    })
}

/// JavaScript that puts the snapshot back into the page, or `None` if the
/// snapshot is not one of ours. It does nothing unless the page is at the
/// snapshot's URL, sets each field through the native setter (so frameworks
/// such as React see the change), fires `input` and `change`, and retries
/// for a few seconds for forms that render late.
pub fn restore_script(snapshot: &PageSnapshot) -> Option<String> {
    let state = parse_state(&snapshot.data).ok()?;
    // Re-serialized from typed data: a valid JavaScript literal.
    let literal = serde_json::to_string(&state).ok()?;
    Some(format!("({RESTORE_JS})({literal});"))
}

const RESTORE_JS: &str = r#"(snap) => {
  if (location.href !== snap.url) return;
  const setter = (el, prop) => {
    for (let p = Object.getPrototypeOf(el); p; p = Object.getPrototypeOf(p)) {
      const d = Object.getOwnPropertyDescriptor(p, prop);
      if (d && d.set) return d.set;
    }
    return null;
  };
  const set = (el, prop, v) => {
    const s = setter(el, prop);
    if (s) s.call(el, v); else el[prop] = v;
  };
  // Editor HTML goes back through an allowlist: text structure and links
  // only, no attributes but a checked href, no scripts, images or frames.
  const keep = new Set(['p', 'br', 'div', 'span', 'b', 'strong', 'i', 'em', 'u', 's', 'strike', 'del', 'ins',
    'sub', 'sup', 'code', 'pre', 'blockquote', 'ul', 'ol', 'li', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
    'a', 'hr', 'table', 'thead', 'tbody', 'tr', 'td', 'th', 'mark', 'small']);
  const drop = new Set(['script', 'style', 'template', 'iframe', 'frame', 'object', 'embed', 'svg', 'math',
    'noscript', 'img', 'video', 'audio', 'picture', 'source', 'link', 'meta', 'form', 'input', 'button',
    'textarea', 'select', 'canvas']);
  const clean = (html) => {
    const inert = document.implementation.createHTMLDocument('');
    const src = new DOMParser().parseFromString('<body>' + html, 'text/html').body;
    const out = inert.createElement('div');
    const copy = (from, to) => {
      for (const n of from.childNodes) {
        if (n.nodeType === 3) { to.append(inert.createTextNode(n.data)); continue; }
        if (n.nodeType !== 1) continue;
        const tag = n.localName;
        if (drop.has(tag)) continue;
        if (!keep.has(tag)) { copy(n, to); continue; }
        const e = inert.createElement(tag);
        if (tag === 'a') {
          try {
            const u = new URL(n.getAttribute('href') || '', location.href);
            if (['http:', 'https:', 'mailto:'].includes(u.protocol)) e.setAttribute('href', u.href);
          } catch (err) {}
        }
        copy(n, e);
        to.append(e);
      }
    };
    copy(src, out);
    return out.innerHTML;
  };
  const docFor = (frame) => {
    let doc = document;
    for (const p of frame || []) {
      let f = null;
      try { f = doc.querySelector(p); } catch (e) { return null; }
      let d = null;
      try { d = f && f.contentDocument; } catch (e) {}
      if (!d || d.readyState === 'loading') return null;
      doc = d;
    }
    return doc;
  };
  const editor = (el, html) => {
    const doc = el.ownerDocument;
    const before = document.activeElement;
    el.focus({ preventScroll: true });
    const range = doc.createRange();
    range.selectNodeContents(el);
    const sel = doc.getSelection();
    sel.removeAllRanges();
    sel.addRange(range);
    // Through the editing pipeline, so editors that watch the DOM keep up.
    if (!doc.execCommand('insertHTML', false, html)) el.innerHTML = html;
    sel.removeAllRanges();
    el.blur();
    if (before && before !== document.body && before.focus) before.focus({ preventScroll: true });
    else if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur();
  };
  // Fields put back, to put back again if the page's own scripts rebuild
  // or reset them while starting up (Wikipedia's search box does). Only
  // until the user acts: their own edits are never overwritten.
  const done = [];
  let userActed = false;
  const acted = (e) => { if (e.isTrusted) userActed = true; };
  for (const t of ['keydown', 'mousedown', 'input', 'paste']) addEventListener(t, acted, true);
  const lost = (f) => {
    const doc = docFor(f.frame);
    let el = null;
    try { el = doc && doc.querySelector(f.path); } catch (e) { return false; }
    if (!el || el.localName !== f.tag || (el.type || '').toLowerCase() !== f.type) return false;
    if (f.checked !== undefined) return el.checked !== f.checked && el.checked === el.defaultChecked;
    if (f.value !== undefined && f.selected === undefined) return el.value !== f.value && el.value === el.defaultValue;
    return false;
  };
  const apply = (fields) => fields.filter((f) => {
    const doc = docFor(f.frame);
    if (!doc) return true;
    let el = null;
    try { el = doc.querySelector(f.path); } catch (e) { return false; }
    if (!el || el.localName !== f.tag) return true;
    if (f.type === 'contenteditable') {
      if (!el.isContentEditable) return true;
      editor(el, clean(f.value));
      return false;
    }
    if ((el.type || '').toLowerCase() !== f.type) return true;
    if (f.checked !== undefined) set(el, 'checked', f.checked);
    else if (f.selected !== undefined) Array.from(el.options).forEach((o, i) => { o.selected = f.selected.includes(i); });
    else set(el, 'value', f.value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    if (!done.includes(f)) done.push(f);
    return false;
  });
  let left = apply(snap.fields);
  window.scrollTo(snap.scrollX, snap.scrollY);
  // Every half second for 10 s: fields that were not there yet, and
  // fields the page emptied again.
  let tries = 0;
  const retry = () => {
    if (userActed || ++tries > 20) {
      for (const t of ['keydown', 'mousedown', 'input', 'paste']) removeEventListener(t, acted, true);
      return;
    }
    left = apply(left.concat(done.filter(lost)));
    if (tries === 2) window.scrollTo(snap.scrollX, snap.scrollY);
    setTimeout(retry, 500);
  };
  setTimeout(retry, 500);
}"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(page_json: &str) -> Vec<u8> {
        serde_json::json!({ "result": { "type": "string", "value": page_json } })
            .to_string()
            .into_bytes()
    }

    const PAGE: &str = r##"{"url":"http://127.0.0.1:8765/form.html","scrollX":0,"scrollY":120,
        "fields":[{"path":"#t","tag":"input","type":"text","name":"title","value":"Draft"},
                  {"path":"html > body:nth-of-type(1) > input:nth-of-type(2)","tag":"input","type":"checkbox","name":"","checked":true},
                  {"path":"#s","tag":"select","type":"select-one","name":"","selected":[2]}]}"##;

    #[test]
    fn parses_a_page_snapshot() {
        let s = parse_evaluate_reply(&reply(PAGE)).unwrap();
        assert_eq!(s.url, "http://127.0.0.1:8765/form.html");
        assert_eq!(s.fields, 3);
        assert!(s.data.contains("Draft"));
        assert!(
            !format!("{s:?}").contains("Draft"),
            "Debug must not show typed text"
        );
    }

    #[test]
    fn rejects_exceptions_unknown_fields_and_oversize() {
        let thrown = br#"{"result":{"type":"object"},"exceptionDetails":{"text":"Uncaught"}}"#;
        assert_eq!(
            parse_evaluate_reply(thrown),
            Err(SnapshotError::Evaluate("Uncaught".into()))
        );
        let extra = r#"{"url":"x","scrollX":0,"scrollY":0,"fields":[],"cookie":"1"}"#;
        assert!(matches!(
            parse_evaluate_reply(&reply(extra)),
            Err(SnapshotError::Invalid(_))
        ));
        let big = format!(
            r##"{{"url":"x","scrollX":0,"scrollY":0,"fields":[{{"path":"#a","tag":"textarea","type":"textarea","name":"","value":"{}"}}]}}"##,
            "a".repeat(MAX_SNAPSHOT_BYTES)
        );
        assert!(matches!(
            parse_evaluate_reply(&reply(&big)),
            Err(SnapshotError::TooLarge(_))
        ));
    }

    #[test]
    fn restore_script_embeds_validated_data_only() {
        let s = parse_evaluate_reply(&reply(PAGE)).unwrap();
        let js = restore_script(&s).unwrap();
        assert!(js.starts_with("((snap) => {"));
        assert!(js.contains(r#""value":"Draft""#));

        let forged = PageSnapshot {
            url: "x".into(),
            fields: 0,
            data: "alert(1)".into(),
        };
        assert_eq!(restore_script(&forged), None);
    }

    #[test]
    fn typed_text_cannot_break_out_of_the_literal() {
        let page = r##"{"url":"u","scrollX":0,"scrollY":0,"fields":[{"path":"#a","tag":"textarea","type":"textarea","name":"","value":"\"});alert(1);// </script>"}]}"##;
        let js = restore_script(&parse_evaluate_reply(&reply(page)).unwrap()).unwrap();
        let literal = js
            .strip_prefix(&format!("({RESTORE_JS})("))
            .and_then(|r| r.strip_suffix(");"))
            .unwrap();
        let back: serde_json::Value = serde_json::from_str(literal).unwrap();
        assert_eq!(
            back["fields"][0]["value"],
            "\"});alert(1);//\u{2028}</script>"
        );
    }

    #[test]
    fn isolated_world_steps() {
        let tree =
            br#"{"frameTree":{"frame":{"id":"F00D","loaderId":"L","url":"u"},"childFrames":[]}}"#;
        assert_eq!(main_frame_id(tree).as_deref(), Some("F00D"));
        assert_eq!(main_frame_id(b"{}"), None);
        assert_eq!(world_params("F00D")["worldName"], WORLD);
        assert_eq!(world_context(br#"{"executionContextId":7}"#), Some(7));
        assert_eq!(world_context(br#"{"executionContextId":"7"}"#), None);
        let eval = evaluate_params(7);
        assert_eq!(eval["contextId"], 7);
        let js = eval["expression"].as_str().unwrap();
        assert!(!js.contains("MAX_DEPTH") && js.contains(">= 4"));
        assert_eq!(watch_params()["worldName"], WORLD);
    }

    #[test]
    fn editors_and_frames_round_trip() {
        let page = r##"{"url":"u","scrollX":0,"scrollY":0,"fields":[
            {"path":"#ed","tag":"div","type":"contenteditable","name":"","value":"<p>Hi</p>"},
            {"path":"#ta","tag":"textarea","type":"textarea","name":"","value":"x","frame":["#same"]}]}"##;
        let s = parse_evaluate_reply(&reply(page)).unwrap();
        assert_eq!(s.fields, 2);
        let js = restore_script(&s).unwrap();
        assert!(js.contains(r##""frame":["#same"]"##));
        assert!(js.contains("contenteditable"));

        let deep = format!(
            r##"{{"url":"u","scrollX":0,"scrollY":0,"fields":[{{"path":"#a","tag":"input","type":"text","name":"","value":"v","frame":{}}}]}}"##,
            serde_json::to_string(&vec!["#f"; MAX_FRAME_DEPTH + 1]).unwrap()
        );
        assert!(matches!(
            parse_evaluate_reply(&reply(&deep)),
            Err(SnapshotError::Invalid(_))
        ));
    }
}
