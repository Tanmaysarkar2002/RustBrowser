//! Native ad and tracker blocking.
//!
//! Wraps Brave's `adblock` engine for use from the engine's network hook.
//! In CEF, `OnBeforeResourceLoad` runs on the IO thread for every request, so:
//!
//! * the filter engine and the per-site shield table are behind [`ArcSwap`]:
//!   readers never wait for a filter-list update, which builds a new engine
//!   off-thread and swaps it in;
//! * a decision allocates only for the parsed request; it does take one
//!   uncontended mutex inside `adblock` (its regex cache), which the
//!   `decide` benchmark covers.
//!
//! Top-level documents are never blocked here: blocking a navigation needs a
//! user-facing interstitial, which is a UI feature for later.

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use arc_swap::ArcSwap;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Resource types, matching the names filter lists use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceType {
    Document,
    Subdocument,
    Stylesheet,
    Script,
    Image,
    Font,
    Media,
    Xhr,
    Ping,
    WebSocket,
    Other,
}

impl ResourceType {
    const fn as_filter_type(self) -> &'static str {
        match self {
            ResourceType::Document => "document",
            ResourceType::Subdocument => "subdocument",
            ResourceType::Stylesheet => "stylesheet",
            ResourceType::Script => "script",
            ResourceType::Image => "image",
            ResourceType::Font => "font",
            ResourceType::Media => "media",
            ResourceType::Xhr => "xmlhttprequest",
            ResourceType::Ping => "ping",
            ResourceType::WebSocket => "websocket",
            ResourceType::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
    /// Serve a replacement resource instead (e.g. a no-op script).
    Redirect(String),
}

/// Running totals for the shields UI.
#[derive(Debug, Default)]
pub struct Counters {
    pub checked: AtomicU64,
    pub blocked: AtomicU64,
}

pub struct PrivacyEngine {
    engine: ArcSwap<Engine>,
    /// Hosts where the user turned shields off. Absent = shields on.
    disabled_hosts: ArcSwap<HashMap<String, ()>>,
    pub counters: Counters,
}

impl std::fmt::Debug for PrivacyEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivacyEngine")
            .field("counters", &self.counters)
            .finish_non_exhaustive()
    }
}

/// Compile filter lists (EasyList syntax) into an engine. Slow (tens to
/// hundreds of ms for full lists): call it off the IO thread.
pub fn compile<'a>(lists: impl IntoIterator<Item = &'a str>) -> Engine {
    let mut set = FilterSet::new(false);
    for list in lists {
        set.add_filter_list(list.to_owned(), ParseOptions::default());
    }
    Engine::new_with_filter_set(set)
}

impl PrivacyEngine {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine: ArcSwap::from_pointee(engine),
            disabled_hosts: ArcSwap::default(),
            counters: Counters::default(),
        }
    }

    pub fn from_lists<'a>(lists: impl IntoIterator<Item = &'a str>) -> Self {
        Self::new(compile(lists))
    }

    /// Swap in a newly compiled engine. Requests in flight finish on the old one.
    pub fn replace_engine(&self, engine: Engine) {
        self.engine.store(Arc::new(engine));
    }

    /// Turn shields off (or back on) for a host.
    pub fn set_shields(&self, host: &str, enabled: bool) {
        self.disabled_hosts.rcu(|current| {
            let mut next = HashMap::clone(current);
            if enabled {
                next.remove(host);
            } else {
                next.insert(host.to_owned(), ());
            }
            next
        });
    }

    pub fn shields_enabled(&self, host: &str) -> bool {
        !self.disabled_hosts.load().contains_key(host)
    }

    /// Decide what to do with a request. `source_url` is the URL of the page
    /// (top-level document) that made it.
    pub fn decide(&self, url: &str, source_url: &str, ty: ResourceType) -> Decision {
        self.counters.checked.fetch_add(1, Ordering::Relaxed);
        if ty == ResourceType::Document {
            return Decision::Allow;
        }
        if let Some(host) = host_of(source_url) {
            if !self.shields_enabled(host) {
                return Decision::Allow;
            }
        }
        // Unparseable URLs (data:, blob:, about:) are not network requests worth filtering.
        let Ok(request) = Request::new(url, source_url, ty.as_filter_type(), "GET") else {
            return Decision::Allow;
        };
        let result = self.engine.load().check_network_request(&request);
        if !result.should_block() {
            return Decision::Allow;
        }
        self.counters.blocked.fetch_add(1, Ordering::Relaxed);
        match result.redirect {
            Some(resource) => Decision::Redirect(resource),
            None => Decision::Block,
        }
    }
}

/// Host part of an http(s) URL, without allocating.
fn host_of(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(authority.split(':').next().unwrap_or(authority))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "\
||ads.example^
||tracker.example^$third-party
@@||ads.example/allowed.js
";

    fn engine() -> PrivacyEngine {
        PrivacyEngine::from_lists([RULES])
    }

    #[test]
    fn blocks_listed_third_party_requests() {
        let e = engine();
        assert_eq!(
            e.decide(
                "https://ads.example/banner.js",
                "https://news.example/",
                ResourceType::Script
            ),
            Decision::Block
        );
        assert_eq!(
            e.decide(
                "https://tracker.example/p.gif",
                "https://news.example/",
                ResourceType::Image
            ),
            Decision::Block
        );
        assert_eq!(e.counters.blocked.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn honours_exceptions_and_first_party_option() {
        let e = engine();
        assert_eq!(
            e.decide(
                "https://ads.example/allowed.js",
                "https://news.example/",
                ResourceType::Script
            ),
            Decision::Allow
        );
        assert_eq!(
            e.decide(
                "https://tracker.example/app.js",
                "https://tracker.example/",
                ResourceType::Script
            ),
            Decision::Allow
        );
    }

    #[test]
    fn never_blocks_top_level_navigation() {
        assert_eq!(
            engine().decide(
                "https://ads.example/",
                "https://ads.example/",
                ResourceType::Document
            ),
            Decision::Allow
        );
    }

    #[test]
    fn per_site_shields_toggle() {
        let e = engine();
        e.set_shields("news.example", false);
        assert_eq!(
            e.decide(
                "https://ads.example/b.js",
                "https://news.example/a",
                ResourceType::Script
            ),
            Decision::Allow
        );
        e.set_shields("news.example", true);
        assert_eq!(
            e.decide(
                "https://ads.example/b.js",
                "https://news.example/a",
                ResourceType::Script
            ),
            Decision::Block
        );
    }

    #[test]
    fn hot_swap_takes_effect() {
        let e = engine();
        e.replace_engine(compile(["||cdn.example^"]));
        assert_eq!(
            e.decide(
                "https://ads.example/b.js",
                "https://news.example/",
                ResourceType::Script
            ),
            Decision::Allow
        );
        assert_eq!(
            e.decide(
                "https://cdn.example/x.js",
                "https://news.example/",
                ResourceType::Script
            ),
            Decision::Block
        );
    }

    #[test]
    fn engine_is_shareable_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PrivacyEngine>();
    }

    #[test]
    fn host_parsing() {
        assert_eq!(
            host_of("https://user@a.example:8443/x?y"),
            Some("a.example")
        );
        assert_eq!(host_of("http://b.example"), Some("b.example"));
        assert_eq!(host_of("data:text/plain,hi"), None);
    }
}
