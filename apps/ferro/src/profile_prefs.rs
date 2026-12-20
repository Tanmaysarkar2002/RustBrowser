//! Chromium profile preferences Ferro sets before Chromium starts.
//!
//! Two background requests can only be stopped by preferences, not by
//! switches or features: the spellcheck dictionary download
//! (redirector.gvt1.com) and network prediction. CEF's runtime
//! `set_preference` refuses every write in this setup (all four we tried
//! returned false), so Ferro writes them into the profile's `Preferences`
//! file before Chromium reads it.

use serde_json::{Map, Value, json};

/// Preferences forced at every start, as (dotted path, value).
/// - `spellcheck.dictionaries = []` and `browser.enable_spellchecking =
///   false`: no dictionary to download. Spellcheck comes back when Ferro
///   ships dictionaries itself.
/// - `net.network_prediction_options = 2` ("never"): no preconnects or
///   prefetches the user did not ask for. A navigation can start a few tens
///   of milliseconds later.
/// - `history.saving_disabled = true`: Chromium keeps no history database
///   of its own. Ferro keeps the history, encrypted (ADR 0012); Chromium's
///   would be a plaintext copy of every address visited.
/// - `download_bubble.partial_view_enabled = false`: Chromium's own
///   download bubble stays shut (it opened on Windows, beside Ferro's
///   downloads list, naming files by their partial `.crdownload` names).
fn forced() -> [(&'static str, Value); 5] {
    [
        ("history.saving_disabled", json!(true)),
        ("download_bubble.partial_view_enabled", json!(false)),
        ("browser.enable_spellchecking", json!(false)),
        ("spellcheck.dictionaries", json!([])),
        ("net.network_prediction_options", json!(2)),
    ]
}

/// Preferences Chromium keeps that name sites the user visited, removed at
/// every start and after Chromium has shut down (see `write`):
/// - `partition.per_host_zoom_levels`: each site's zoom (Ctrl+=). Ferro
///   remembers zoom per site while it runs, in Chromium's memory; on disk
///   it would be a plaintext list of sites (ADR 0009).
const FORGOTTEN: [&str; 1] = ["partition.per_host_zoom_levels"];

/// `prefs` (the file's JSON, or empty) with the forced preferences set,
/// everything else kept. `None` if `prefs` is not a JSON object: then the
/// file is left alone, and Chromium deals with it.
///
/// `downloads` is the downloads folder (ADR 0011): Chromium's own
/// `download.default_directory`, and the folders its save dialogs start in
/// (`savefile.default_directory`, and `selectfile.last_directory` for "Ask
/// where to save") unless the user already picked one, which Chromium
/// remembers there.
pub fn apply(prefs: &str, downloads: &str) -> Option<String> {
    let mut root: Value = if prefs.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(prefs).ok()?
    };
    root.as_object()?;
    for (path, value) in forced() {
        set(&mut root, path, value);
    }
    for path in FORGOTTEN {
        remove(&mut root, path);
    }
    set(&mut root, "download.default_directory", json!(downloads));
    for path in ["savefile.default_directory", "selectfile.last_directory"] {
        let pointer = format!("/{}", path.replace('.', "/"));
        let remembered = root
            .pointer(&pointer)
            .and_then(Value::as_str)
            .is_some_and(|d| !d.is_empty());
        if !remembered {
            set(&mut root, path, json!(downloads));
        }
    }
    serde_json::to_string(&root).ok()
}

fn set(root: &mut Value, path: &str, value: Value) {
    let mut node = root;
    let mut parts = path.split('.').peekable();
    while let Some(key) = parts.next() {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        let map = node.as_object_mut().expect("made an object above");
        if parts.peek().is_none() {
            map.insert(key.to_owned(), value);
            return;
        }
        node = map
            .entry(key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
    }
}

fn remove(root: &mut Value, path: &str) {
    let Some((parent, key)) = path.rsplit_once('.') else {
        return;
    };
    let pointer = format!("/{}", parent.replace('.', "/"));
    if let Some(map) = root.pointer_mut(&pointer).and_then(Value::as_object_mut) {
        map.remove(key);
    }
}

/// Apply the forced preferences to `<profile>/Default/Preferences`,
/// replacing the file atomically (readable by the user only).
pub fn write(profile: &std::path::Path, downloads: &std::path::Path) -> std::io::Result<()> {
    let dir = profile.join("Default");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("Preferences");
    let current = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let Some(updated) = apply(&current, &downloads.to_string_lossy()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Preferences is not a JSON object",
        ));
    };
    if updated == current {
        return Ok(());
    }
    let tmp = dir.join("Preferences.ferro-tmp");
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, &path)
}

/// Chromium's own databases of visited addresses, in plaintext, relative to
/// the profile: its history (from before `history.saving_disabled`), the
/// most-visited pages it derives from it, the network predictor's list of
/// typed addresses, and the segmentation platform's URL-keyed metrics
/// (from before its features were turned off; see `shell`). Ferro uses none
/// of them (ADR 0012).
const PLAINTEXT_HISTORY: [&str; 4] = [
    "Default/History",
    "Default/Top Sites",
    "Default/Network Action Predictor",
    "segmentation_platform/ukm_db",
];

/// Delete those databases with their journals, before Chromium starts.
/// Returns how many files went.
pub fn remove_plaintext_history(profile: &std::path::Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for name in PLAINTEXT_HISTORY {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            match std::fs::remove_file(profile.join(format!("{name}{suffix}"))) {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_forced_values_and_keeps_the_rest() {
        let out = apply(
            r#"{"spellcheck":{"dictionaries":["en-US"],"dictionary":""},"intl":{"x":1}}"#,
            "/d",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["spellcheck"]["dictionaries"], json!([]));
        assert_eq!(v["spellcheck"]["dictionary"], json!(""), "siblings kept");
        assert_eq!(v["browser"]["enable_spellchecking"], json!(false));
        assert_eq!(v["net"]["network_prediction_options"], json!(2));
        assert_eq!(v["history"]["saving_disabled"], json!(true));
        assert_eq!(v["intl"]["x"], json!(1));
        assert_eq!(v["download"]["default_directory"], json!("/d"));
        assert_eq!(v["savefile"]["default_directory"], json!("/d"));
        assert_eq!(v["selectfile"]["last_directory"], json!("/d"));
    }

    #[test]
    fn forgets_site_zoom_levels() {
        let out = apply(
            r#"{"partition":{"per_host_zoom_levels":{"x":{"a.example":{"zoom_level":0.5}}},"other":1}}"#,
            "/d",
        )
        .unwrap();
        assert!(!out.contains("a.example"));
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["partition"]["other"], json!(1));
        assert!(v["partition"].get("per_host_zoom_levels").is_none());
    }

    #[test]
    fn keeps_the_folder_last_saved_to() {
        let out = apply(
            r#"{"savefile":{"default_directory":"/home/me/Taxes"}}"#,
            "/d",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["savefile"]["default_directory"], json!("/home/me/Taxes"));
        assert_eq!(v["download"]["default_directory"], json!("/d"));
    }

    #[test]
    fn creates_a_file_from_nothing_and_replaces_non_objects_on_the_path() {
        let v: Value = serde_json::from_str(&apply("", "/d").unwrap()).unwrap();
        assert_eq!(v["net"]["network_prediction_options"], json!(2));
        let v: Value = serde_json::from_str(&apply(r#"{"net":5}"#, "/d").unwrap()).unwrap();
        assert_eq!(v["net"]["network_prediction_options"], json!(2));
    }

    #[test]
    fn removes_chromium_history_files_only() {
        let profile = std::env::temp_dir().join(format!("ferro-prefs-{}", std::process::id()));
        let dir = profile.join("Default");
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "History",
            "History-journal",
            "Top Sites",
            "Cookies",
            "Preferences",
        ] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let seg = profile.join("segmentation_platform");
        std::fs::create_dir_all(&seg).unwrap();
        std::fs::write(seg.join("ukm_db"), "x").unwrap();
        assert_eq!(remove_plaintext_history(&profile).unwrap(), 4);
        assert!(!seg.join("ukm_db").exists());
        assert!(dir.join("Cookies").exists() && dir.join("Preferences").exists());
        assert!(!dir.join("History").exists());
        assert_eq!(remove_plaintext_history(&profile).unwrap(), 0);
        std::fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn leaves_a_broken_file_alone() {
        assert_eq!(apply("{not json", "/d"), None);
        assert_eq!(apply("[1,2]", "/d"), None);
    }
}
