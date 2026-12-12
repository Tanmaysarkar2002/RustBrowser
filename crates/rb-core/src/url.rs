//! The few URL pieces the browser core needs, without allocating and
//! without a full URL parser: they label things (a site, a permission
//! origin, a shields exception); Chromium does the real parsing.

/// `http://` or `https://`.
pub fn is_web(url: &str) -> bool {
    let lower = |n: usize| url.get(..n).map(str::to_ascii_lowercase);
    lower(7).as_deref() == Some("http://") || lower(8).as_deref() == Some("https://")
}

/// `host:port` of `scheme://user@host:port/path?query#fragment`, without the
/// user info. Text with no `scheme://` starts with it (`a.example/b`).
pub fn authority(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.rsplit('@').next().unwrap_or(authority)
}

/// The host of [`authority`], without the port. An IPv6 address keeps its
/// brackets (`[::1]`).
pub fn host(url: &str) -> &str {
    let authority = authority(url);
    if authority.starts_with('[') {
        authority.split_inclusive(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces() {
        let u = "https://user:pw@Www.Example.com:8443/a/b?c=d:e#f";
        assert_eq!(authority(u), "Www.Example.com:8443");
        assert_eq!(host(u), "Www.Example.com");
        assert_eq!(host("http://[::1]:80/"), "[::1]");
        assert_eq!(host("https://a.example?x=1:2"), "a.example");
        assert_eq!(host("a.example/path"), "a.example");
        assert_eq!(host("https://a.example"), "a.example");
        assert!(is_web("HTTPS://a.example/") && is_web("http://a"));
        assert!(!is_web("blob:https://a.example/x") && !is_web("file:///x") && !is_web("ht"));
    }
}
