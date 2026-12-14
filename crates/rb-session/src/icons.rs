//! Site icons (favicons), one per site, saved encrypted like the history
//! (ADR 0009): which icons are kept says which sites were visited.
//!
//! Keyed by host without `www.` ([`site_key`]). Each is a small PNG kept as
//! a `data:` URL, ready for the UI pages. Icons older than
//! [`REFRESH_SECS`] are fetched again on the next visit; beyond
//! [`MAX_SITES`] the least recently fetched go first.

use crate::sealed::{self, StoreError};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rb_vault::Key;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::Path;

const PURPOSE: &str = "ferro-icons-v1";
pub const MAX_SITES: usize = 1000;
/// Larger icons are not kept (a 32×32 PNG is 1–4 KB).
pub const MAX_PNG_BYTES: usize = 16 * 1024;
pub const REFRESH_SECS: u64 = 7 * 24 * 60 * 60;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const DATA_PREFIX: &str = "data:image/png;base64,";
/// `MAX_SITES` icons at the size limit, base64, with room to spare.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    pub site: String,
    /// `data:image/png;base64,…`
    pub data: String,
    /// When it was fetched, in seconds since the Unix epoch.
    pub fetched: u64,
}

#[derive(Debug, Default)]
pub struct Icons {
    by_site: HashMap<String, Icon>,
}

/// The key a page's icon is kept under: its host, lower case, without
/// `www.`; empty for pages without one.
pub fn site_key(url: &str) -> String {
    if !rb_core::url::is_web(url) {
        return String::new();
    }
    let host = rb_core::url::host(url).to_ascii_lowercase();
    match host.strip_prefix("www.") {
        Some(rest) => rest.to_owned(),
        None => host,
    }
}

impl Icons {
    pub fn len(&self) -> usize {
        self.by_site.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_site.is_empty()
    }

    /// The site's icon as a `data:` URL.
    pub fn get(&self, site: &str) -> Option<&str> {
        self.by_site.get(site).map(|i| i.data.as_str())
    }

    /// Whether the site's icon should be fetched: none yet, or an old one.
    pub fn needs(&self, site: &str, now: u64) -> bool {
        !site.is_empty()
            && self
                .by_site
                .get(site)
                .is_none_or(|i| now.saturating_sub(i.fetched) >= REFRESH_SECS)
    }

    /// Keep `png` as the site's icon. False (and nothing kept) for an empty
    /// site or anything but a PNG within `MAX_PNG_BYTES`.
    pub fn set(&mut self, site: &str, png: &[u8], now: u64) -> bool {
        if site.is_empty() || png.len() > MAX_PNG_BYTES || !png.starts_with(PNG_MAGIC) {
            return false;
        }
        let data = format!("{DATA_PREFIX}{}", BASE64.encode(png));
        self.by_site.insert(
            site.to_owned(),
            Icon {
                site: site.to_owned(),
                data,
                fetched: now,
            },
        );
        if self.by_site.len() > MAX_SITES {
            self.evict_oldest();
        }
        true
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .by_site
            .values()
            .min_by_key(|i| i.fetched)
            .map(|i| i.site.clone());
        if let Some(site) = oldest {
            self.by_site.remove(&site);
        }
    }

    pub fn remove(&mut self, site: &str) -> bool {
        self.by_site.remove(site).is_some()
    }

    pub fn clear(&mut self) {
        self.by_site.clear();
    }

    /// Rebuild from saved entries, dropping any that are not valid icons.
    fn from_entries(entries: Vec<Icon>) -> Self {
        let by_site = entries
            .into_iter()
            .filter(|i| {
                !i.site.is_empty()
                    && i.data.starts_with(DATA_PREFIX)
                    && i.data.len() <= DATA_PREFIX.len() + MAX_PNG_BYTES.div_ceil(3) * 4
            })
            .map(|i| (i.site.clone(), i))
            .collect::<HashMap<_, _>>();
        let mut icons = Self { by_site };
        while icons.by_site.len() > MAX_SITES {
            icons.evict_oldest();
        }
        icons
    }
}

/// Encrypt and write the icons.
pub fn save(path: &Path, icons: &Icons, key: &Key) -> io::Result<()> {
    let entries: Vec<&Icon> = icons.by_site.values().collect();
    sealed::save(path, key, PURPOSE, &entries)
}

/// Read the icons; none when there is no file.
pub fn load(path: &Path, key: &Key) -> Result<Icons, StoreError> {
    let entries: Vec<Icon> = sealed::load(path, key, PURPOSE, MAX_FILE_BYTES)?;
    Ok(Icons::from_entries(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn png(extra: usize) -> Vec<u8> {
        let mut p = PNG_MAGIC.to_vec();
        p.resize(PNG_MAGIC.len() + extra, 7);
        p
    }

    #[test]
    fn keys_by_host_without_www() {
        assert_eq!(site_key("https://www.GitHub.com:8443/a?b"), "github.com");
        assert_eq!(site_key("http://localhost:8080/"), "localhost");
        assert_eq!(site_key("about:blank"), "");
        assert_eq!(site_key("data:text/html,x"), "");
    }

    #[test]
    fn keeps_only_small_pngs() {
        let mut icons = Icons::default();
        assert!(icons.needs("a.example", NOW));
        assert!(icons.set("a.example", &png(100), NOW));
        assert!(icons.get("a.example").unwrap().starts_with(DATA_PREFIX));
        assert!(!icons.needs("a.example", NOW + 60));
        assert!(icons.needs("a.example", NOW + REFRESH_SECS));
        assert!(!icons.set("b.example", b"<svg/>", NOW), "not a PNG");
        assert!(
            !icons.set("b.example", &png(MAX_PNG_BYTES), NOW),
            "too large"
        );
        assert!(!icons.set("", &png(1), NOW));
        assert!(!icons.needs("", NOW));
        assert_eq!(icons.len(), 1);
        assert!(icons.remove("a.example"));
        assert!(icons.is_empty());
    }

    #[test]
    fn evicts_the_least_recently_fetched() {
        let mut icons = Icons::default();
        for i in 0..=MAX_SITES {
            icons.set(&format!("s{i}.example"), &png(1), NOW + i as u64);
        }
        assert_eq!(icons.len(), MAX_SITES);
        assert!(icons.get("s0.example").is_none());
        assert!(icons.get("s1.example").is_some());
    }

    #[test]
    fn saves_encrypted_and_reloads() {
        let dir = std::env::temp_dir().join(format!("rb-icons-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("icons.bin");
        let key = Key::generate();
        let mut icons = Icons::default();
        icons.set("clinic.example", &png(50), NOW);
        save(&path, &icons, &key).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(14).any(|w| w == b"clinic.example"),
            "encrypted"
        );
        let back = load(&path, &key).unwrap();
        assert_eq!(back.get("clinic.example"), icons.get("clinic.example"));
        assert!(load(&path, &Key::generate()).is_err());
        assert!(load(&dir.join("none.bin"), &key).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
