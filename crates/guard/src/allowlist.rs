use bagent_core::{Action, Error, Result};
use url::Url;

/// Per-task origin allowlist. Non-http(s) URLs (`file:`, `chrome:`, `view-source:`, ...) are
/// always denied, except `about:blank` while unrestricted. Empty means any http(s) origin;
/// once any pattern is set, every origin not matching one is denied.
///
/// Patterns: `example.com` (that host, http or https, default port), `*.example.com` (any
/// subdomain, not the apex), or a full origin like `https://example.com:8443` (exact).
#[derive(Debug, Clone, Default)]
pub struct OriginAllowlist {
    patterns: Vec<Pattern>,
}

#[derive(Debug, Clone)]
struct Pattern {
    scheme: Option<String>,
    host: HostPattern,
    /// `None` means the scheme's default port only.
    port: Option<u16>,
}

#[derive(Debug, Clone)]
enum HostPattern {
    Exact(String),
    /// Stored with a leading dot, e.g. `.example.com`.
    Suffix(String),
}

impl OriginAllowlist {
    pub fn new<S: AsRef<str>>(patterns: impl IntoIterator<Item = S>) -> Result<Self> {
        let patterns = patterns
            .into_iter()
            .map(|p| Pattern::parse(p.as_ref()))
            .collect::<Result<_>>()?;
        Ok(Self { patterns })
    }

    pub fn is_restricted(&self) -> bool {
        !self.patterns.is_empty()
    }

    pub fn allows(&self, url: &str) -> bool {
        let Ok(u) = Url::parse(url) else {
            return false;
        };
        if !matches!(u.scheme(), "http" | "https") {
            return !self.is_restricted() && u.as_str() == "about:blank";
        }
        if !self.is_restricted() {
            return true;
        }
        let Some(host) = u.host_str().map(normalize_host) else {
            return false;
        };
        self.patterns.iter().any(|p| p.matches(&u, &host))
    }

    pub fn check_url(&self, url: &str) -> Result<()> {
        if self.allows(url) {
            Ok(())
        } else {
            Err(Error::Denied(format!("origin not in allowlist: {url}")))
        }
    }

    /// Checks the page the action runs on and, for `Navigate` and `OpenTab`, the
    /// destination. Switching or closing a tab touches no page: the next action is checked
    /// on the tab it lands on. Pass the destination with placeholders already resolved.
    pub fn check_action(&self, page_url: &str, action: &Action) -> Result<()> {
        match action {
            Action::Navigate { url } | Action::OpenTab { url, .. } => self.check_url(url),
            Action::SwitchTab { .. } | Action::CloseTab { .. } => Ok(()),
            _ => self.check_url(page_url),
        }
    }
}

impl Pattern {
    fn parse(raw: &str) -> Result<Self> {
        let bad = || Error::Parse(format!("bad origin pattern: {raw:?}"));
        let raw = raw.trim();
        if raw.contains("://") {
            let u = Url::parse(raw).map_err(|_| bad())?;
            if !matches!(u.scheme(), "http" | "https") || u.path() != "/" {
                return Err(bad());
            }
            let host = u.host_str().ok_or_else(bad)?;
            if host.contains('*') {
                return Err(bad());
            }
            return Ok(Self {
                scheme: Some(u.scheme().to_string()),
                host: HostPattern::Exact(normalize_host(host)),
                port: u.port(),
            });
        }
        let (wild, host) = match raw.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        if host.is_empty() || host.contains(['*', '/', ':']) {
            return Err(bad());
        }
        // Run the host through the URL parser so IDNs and case match how pages are parsed.
        let u = Url::parse(&format!("https://{host}/")).map_err(|_| bad())?;
        let host = normalize_host(u.host_str().ok_or_else(bad)?);
        Ok(Self {
            scheme: None,
            host: if wild {
                HostPattern::Suffix(format!(".{host}"))
            } else {
                HostPattern::Exact(host)
            },
            port: None,
        })
    }

    fn matches(&self, u: &Url, host: &str) -> bool {
        if self.scheme.as_deref().is_some_and(|s| s != u.scheme()) || self.port != u.port() {
            return false;
        }
        match &self.host {
            HostPattern::Exact(h) => h == host,
            HostPattern::Suffix(s) => host.len() > s.len() && host.ends_with(s.as_str()),
        }
    }
}

fn normalize_host(h: &str) -> String {
    h.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Ref;

    fn list(p: &[&str]) -> OriginAllowlist {
        OriginAllowlist::new(p.iter().copied()).unwrap()
    }

    #[test]
    fn empty_allows_every_http_origin() {
        let l = OriginAllowlist::default();
        assert!(!l.is_restricted());
        assert!(l.allows("https://anything.test/x"));
        assert!(l.allows("http://127.0.0.1:8080/"));
        assert!(l.allows("about:blank"));
    }

    #[test]
    fn non_http_schemes_are_denied_even_when_unrestricted() {
        let l = OriginAllowlist::default();
        for url in [
            "file:///Users/me/.ssh/id_rsa",
            "chrome://settings/passwords",
            "view-source:https://x.test/",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "about:config",
            "not a url",
        ] {
            assert!(!l.allows(url), "{url}");
            let go = Action::Navigate { url: url.into() };
            assert!(l.check_action("https://x.test/", &go).is_err(), "{url}");
        }
    }

    #[test]
    fn exact_host() {
        let l = list(&["Example.com"]);
        assert!(l.allows("https://example.com/a?b"));
        assert!(l.allows("http://EXAMPLE.com./"));
        assert!(!l.allows("https://www.example.com/"));
        assert!(!l.allows("https://example.com.evil.test/"));
        assert!(!l.allows("https://example.com:8443/"));
    }

    #[test]
    fn wildcard_subdomain() {
        let l = list(&["*.example.com"]);
        assert!(l.allows("https://a.example.com/"));
        assert!(l.allows("https://a.b.example.com/"));
        assert!(!l.allows("https://example.com/"));
        assert!(!l.allows("https://evilexample.com/"));
        assert!(!l.allows("https://a.example.com.evil.test/"));
    }

    #[test]
    fn full_origin_pattern_is_exact() {
        let l = list(&["https://app.test:8443"]);
        assert!(l.allows("https://app.test:8443/x"));
        assert!(!l.allows("http://app.test:8443/x"));
        assert!(!l.allows("https://app.test/x"));
    }

    #[test]
    fn denies_by_default_once_set() {
        let l = list(&["example.com"]);
        assert!(!l.allows("https://other.test/"));
        assert!(!l.allows("about:blank"));
        assert!(!l.allows("javascript:alert(1)"));
        assert!(!l.allows("file:///etc/passwd"));
        assert!(!l.allows("not a url"));
        // userinfo can't smuggle an allowed host.
        assert!(!l.allows("https://example.com@evil.test/"));
    }

    #[test]
    fn rejects_bad_patterns() {
        for p in [
            "",
            "*",
            "a.*.com",
            "ftp://x.test",
            "https://x.test/path",
            "x.test/p",
        ] {
            assert!(OriginAllowlist::new([p]).is_err(), "{p}");
        }
    }

    #[test]
    fn check_navigate_uses_destination() {
        let l = list(&["example.com"]);
        let go = |url: &str| Action::Navigate { url: url.into() };
        assert!(
            l.check_action("https://other.test/", &go("https://example.com/"))
                .is_ok()
        );
        let err = l
            .check_action("https://example.com/", &go("https://evil.test/"))
            .unwrap_err();
        assert!(matches!(err, Error::Denied(_)));
    }

    #[test]
    fn open_tab_checks_its_destination() {
        let l = list(&["example.com"]);
        let open = |url: &str| Action::OpenTab {
            url: url.into(),
            tab: "t2".into(),
        };
        assert!(
            l.check_action("https://other.test/", &open("https://example.com/"))
                .is_ok()
        );
        assert!(matches!(
            l.check_action("https://example.com/", &open("https://evil.test/")),
            Err(Error::Denied(_))
        ));
        assert!(
            OriginAllowlist::default()
                .check_action("https://x.test/", &open("file:///etc/passwd"))
                .is_err()
        );
    }

    #[test]
    fn switching_or_closing_a_tab_touches_no_page() {
        // The next action is checked against the tab it lands on; a closed current tab has
        // no page at all.
        let l = list(&["example.com"]);
        for a in [
            Action::SwitchTab { tab: "t1".into() },
            Action::CloseTab { tab: "t2".into() },
        ] {
            assert!(l.check_action("about:blank", &a).is_ok(), "{a:?}");
        }
    }

    #[test]
    fn check_any_action_uses_page() {
        let l = list(&["example.com"]);
        let click = Action::Click {
            target: Ref(1).into(),
        };
        assert!(l.check_action("https://example.com/f", &click).is_ok());
        assert!(matches!(
            l.check_action("https://evil.test/f", &click),
            Err(Error::Denied(_))
        ));
    }
}
