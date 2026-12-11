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
//! numbers. Not yet: `contenteditable` editors and fields inside iframes.
//!
//! The script runs in the page's own JavaScript world, so the page can
//! change what it returns. That is acceptable: the result is parsed strictly
//! and size-capped here, and it is only ever applied back to the same page.

use rb_core::PageSnapshot;
use serde::{Deserialize, Serialize};

/// Largest snapshot accepted. A bigger one aborts the discard (the page is
/// kept) instead of dropping the user's text.
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

/// Evaluated in the page. Returns the snapshot as a JSON string.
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
    if (el.id && document.querySelectorAll('#' + CSS.escape(el.id)).length === 1) {
      return '#' + CSS.escape(el.id);
    }
    const parts = [];
    for (let e = el; e && e !== document.documentElement; e = e.parentElement) {
      let i = 1;
      for (let s = e.previousElementSibling; s; s = s.previousElementSibling) {
        if (s.localName === e.localName) i++;
      }
      parts.unshift(e.localName + ':nth-of-type(' + i + ')');
    }
    return ['html'].concat(parts).join(' > ');
  };
  const fields = [];
  for (const el of document.querySelectorAll('input, textarea, select')) {
    const type = (el.type || '').toLowerCase();
    if (el.disabled || skipTypes.has(type) || skipAutocomplete.test(el.autocomplete || '')) continue;
    const f = { path: path(el), tag: el.localName, type: type, name: el.name || '' };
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
  return JSON.stringify({ url: location.href, scrollX: scrollX, scrollY: scrollY, fields: fields });
})()"#;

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
  const apply = (fields) => fields.filter((f) => {
    let el = null;
    try { el = document.querySelector(f.path); } catch (e) { return false; }
    if (!el || el.localName !== f.tag || (el.type || '').toLowerCase() !== f.type) return true;
    if (f.checked !== undefined) set(el, 'checked', f.checked);
    else if (f.selected !== undefined) Array.from(el.options).forEach((o, i) => { o.selected = f.selected.includes(i); });
    else set(el, 'value', f.value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return false;
  });
  let left = apply(snap.fields);
  window.scrollTo(snap.scrollX, snap.scrollY);
  let tries = 0;
  const retry = () => {
    if (!left.length || ++tries > 5) return;
    left = apply(left);
    if (tries === 1) window.scrollTo(snap.scrollX, snap.scrollY);
    setTimeout(retry, 1000);
  };
  setTimeout(retry, 1000);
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
}
