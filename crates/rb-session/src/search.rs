//! Finding pages by what the user types: every word of the query must
//! appear in the title or the address, ignoring case. Shared by history and
//! bookmarks (ADR 0012).
//!
//! Matching is by substring, not fuzzy: over thousands of addresses, fuzzy
//! matching finds letters scattered through any long URL. Case is folded
//! for ASCII only, so it needs no allocation per entry; other letters must
//! match exactly.

use std::cmp::Ordering;

/// A query, split into lowercase words.
#[derive(Debug, Clone, Default)]
pub struct Query {
    words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        Self {
            words: text.split_whitespace().map(str::to_lowercase).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// How well a page matches, or `None` if a word is in neither its
    /// title nor its address. An empty query matches everything with 0.
    ///
    /// Per word: start of the site (`git` in `github.com`) 3; start of a
    /// word in the title 2; anywhere else 1.
    pub fn score(&self, title: &str, url: &str) -> Option<u32> {
        let site = site_part(url);
        self.words.iter().try_fold(0, |total, w| {
            let points = if starts_with_ci(site, w) {
                3
            } else if let Some(at) = find_ci(title, w) {
                if at == 0 || !title.as_bytes()[at - 1].is_ascii_alphanumeric() {
                    2
                } else {
                    1
                }
            } else if find_ci(url, w).is_some() {
                1
            } else {
                return None;
            };
            Some(total + points)
        })
    }
}

/// The address without its scheme and `www.`: where a site's name starts.
fn site_part(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.strip_prefix("www.").unwrap_or(rest)
}

fn starts_with_ci(hay: &str, lower: &str) -> bool {
    hay.len() >= lower.len() && hay.as_bytes()[..lower.len()].eq_ignore_ascii_case(lower.as_bytes())
}

/// Byte offset of `lower` (already lowercase) in `hay`, ignoring ASCII case.
pub fn find_ci(hay: &str, lower: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), lower.as_bytes());
    if n.is_empty() {
        return Some(0);
    }
    if h.len() < n.len() {
        return None;
    }
    let (first, rest) = (n[0], &n[1..]);
    // For a lowercase letter, `b | 0x20` folds exactly 'A'..='Z' onto it.
    let fold = if first.is_ascii_lowercase() { 0x20 } else { 0 };
    (0..=h.len() - n.len())
        .find(|&i| h[i] | fold == first && h[i + 1..i + n.len()].eq_ignore_ascii_case(rest))
}

/// The `k` best of `items` by `better` (best first), in order. O(n + k log k):
/// the rest is never sorted.
pub fn top_k<T>(mut items: Vec<T>, k: usize, better: impl Fn(&T, &T) -> Ordering) -> Vec<T> {
    if k == 0 {
        return Vec::new();
    }
    if items.len() > k {
        items.select_nth_unstable_by(k - 1, &better);
        items.truncate(k);
    }
    items.sort_by(better);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_match() {
        let q = Query::new("Rust  BOOK");
        assert_eq!(
            q.score(
                "The Rust Programming Language",
                "https://doc.rust-lang.org/book/"
            ),
            Some(2 + 1)
        );
        assert_eq!(
            q.score("The Rust Programming Language", "https://a.example/"),
            None
        );
        assert_eq!(Query::new("").score("x", "y"), Some(0));
    }

    #[test]
    fn site_start_beats_title_word_beats_anywhere() {
        let s = |q: &str| Query::new(q).score("Pull requests · rust", "https://www.github.com/x");
        assert_eq!(s("git"), Some(3));
        assert_eq!(s("requests"), Some(2));
        assert_eq!(s("equests"), Some(1));
        assert_eq!(s("hub.com/x"), Some(1));
    }

    #[test]
    fn ascii_case_only() {
        assert_eq!(find_ci("Ünïcode Straße", "straße"), Some(10));
        assert_eq!(find_ci("abc", "abcd"), None);
        assert_eq!(find_ci("xxAbC", "abc"), Some(2));
    }

    #[test]
    fn top_k_keeps_the_best_in_order() {
        let v: Vec<u32> = (0..100).rev().collect();
        assert_eq!(top_k(v.clone(), 3, |a, b| b.cmp(a)), vec![99, 98, 97]);
        assert_eq!(top_k(vec![2, 9], 5, |a, b| b.cmp(a)), vec![9, 2]);
        assert!(top_k(v, 0, |a, b| b.cmp(a)).is_empty());
    }
}
