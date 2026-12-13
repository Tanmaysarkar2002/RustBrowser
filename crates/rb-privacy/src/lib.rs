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
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
}

pub struct PrivacyEngine {
    engine: ArcSwap<Engine>,
    /// Hosts where the user turned shields off. Absent = shields on.
    disabled_hosts: ArcSwap<HashSet<String>>,
    /// Blocking is on (the user's switch). Off, every request is allowed.
    enabled: AtomicBool,
    /// Filter lists have been loaded: an engine made with [`Self::empty`]
    /// blocks nothing until [`Self::replace_engine`].
    has_rules: AtomicBool,
}

impl std::fmt::Debug for PrivacyEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivacyEngine").finish_non_exhaustive()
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
            enabled: AtomicBool::new(true),
            has_rules: AtomicBool::new(true),
        }
    }

    /// An engine with no rules yet, for when the filter lists are still
    /// being fetched: it blocks nothing until [`Self::replace_engine`].
    pub fn empty() -> Self {
        let this = Self::new(Engine::default());
        this.has_rules.store(false, Ordering::Relaxed);
        this
    }

    /// Turn blocking on or off everywhere.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Filter lists are loaded.
    pub fn has_rules(&self) -> bool {
        self.has_rules.load(Ordering::Relaxed)
    }

    /// Blocking is on and has rules to block with.
    pub fn is_active(&self) -> bool {
        self.is_enabled() && self.has_rules()
    }

    pub fn from_lists<'a>(lists: impl IntoIterator<Item = &'a str>) -> Self {
        Self::new(compile(lists))
    }

    /// Swap in a newly compiled engine. Requests in flight finish on the old one.
    pub fn replace_engine(&self, engine: Engine) {
        self.engine.store(Arc::new(engine));
        self.has_rules.store(true, Ordering::Relaxed);
    }

    /// Turn shields off (or back on) for a host.
    pub fn set_shields(&self, host: &str, enabled: bool) {
        self.disabled_hosts.rcu(|current| {
            let mut next = HashSet::clone(current);
            if enabled {
                next.remove(host);
            } else {
                next.insert(host.to_owned());
            }
            next
        });
    }

    pub fn shields_enabled(&self, host: &str) -> bool {
        !self.disabled_hosts.load().contains(host)
    }

    /// Decide what to do with a request. `source_url` is the URL of the page
    /// (top-level document) that made it.
    pub fn decide(&self, url: &str, source_url: &str, ty: ResourceType) -> Decision {
        if ty == ResourceType::Document || !self.is_enabled() {
            return Decision::Allow;
        }
        if rb_core::url::is_web(source_url) && !self.shields_enabled(rb_core::url::host(source_url))
        {
            return Decision::Allow;
        }
        // Unparseable URLs (data:, blob:, about:) are not network requests worth filtering.
        let Ok(request) = Request::new(url, source_url, ty.as_filter_type(), "GET") else {
            return Decision::Allow;
        };
        // No redirect resources are loaded, so a match is a plain block.
        if self
            .engine
            .load()
            .check_network_request(&request)
            .should_block()
        {
            Decision::Block
        } else {
            Decision::Allow
        }
    }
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
    fn global_switch_and_empty_engine() {
        let e = engine();
        let ad = "https://ads.example/banner.js";
        let page = "https://news.example.org/";
        assert_eq!(e.decide(ad, page, ResourceType::Script), Decision::Block);
        e.set_enabled(false);
        assert!(!e.is_active());
        assert_eq!(e.decide(ad, page, ResourceType::Script), Decision::Allow);
        e.set_enabled(true);
        assert_eq!(e.decide(ad, page, ResourceType::Script), Decision::Block);

        let empty = PrivacyEngine::empty();
        assert!(empty.is_enabled() && !empty.has_rules() && !empty.is_active());
        assert_eq!(
            empty.decide(ad, page, ResourceType::Script),
            Decision::Allow
        );
        empty.replace_engine(compile([RULES]));
        assert!(empty.is_active());
        assert_eq!(
            empty.decide(ad, page, ResourceType::Script),
            Decision::Block
        );
    }

    #[test]
    fn engine_is_shareable_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PrivacyEngine>();
    }
}
