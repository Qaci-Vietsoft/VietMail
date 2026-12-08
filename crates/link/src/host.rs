//! Host names in canonical ASCII form (IDNA / Punycode, RFC 3492 via UTS 46).

use url::Url;

/// Longest text still considered for "this link text is a URL" (DNS names are ≤ 253 bytes).
const MAX_SHOWN_URL_LEN: usize = 2048;

/// The ASCII (Punycode) host of a link target, lowercased; `None` for links without a host
/// (`mailto:`, relative, malformed).
#[must_use]
pub fn url_host(href: &str) -> Option<String> {
    let url = Url::parse(href.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "ftp") {
        return None;
    }
    url.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()).filter(|h| !h.is_empty())
}

/// The host a reader would believe a link goes to, when the visible text *looks like* a URL
/// or a bare domain (`https://portal.company.example`, `www.bank.example`, `bank.example/login`).
///
/// Returns `None` for ordinary text ("bấm vào đây", "Click here").
#[must_use]
pub fn shown_url_host(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches(['.', ',', ';', ')']).trim_start_matches('(');
    if t.is_empty() || t.len() > MAX_SHOWN_URL_LEN || t.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = t.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return url_host(t);
    }
    // A bare domain: at least two labels and an alphabetic TLD of two or more letters.
    let host_part = t.split(['/', '?', '#']).next().unwrap_or_default();
    let host_only = host_part.rsplit_once('@').map_or(host_part, |(_, h)| h);
    if host_part.contains('@') {
        // `user@example.com` is an address, not a link text.
        return None;
    }
    let tld = host_only.rsplit_once('.').map(|(_, tld)| tld)?;
    if tld.chars().count() < 2 || !tld.chars().all(char::is_alphabetic) {
        return None;
    }
    url_host(&format!("http://{t}"))
}

/// A domain in its ASCII (Punycode) form, lowercased: `pаypal.com` → `xn--pypal-4ve.com`.
/// `None` when the name is not a valid IDNA domain.
#[must_use]
pub fn domain_to_ascii(domain: &str) -> Option<String> {
    let d = domain.trim().trim_end_matches('.');
    if d.is_empty() {
        return None;
    }
    idna::domain_to_ascii(d).ok().map(|a| a.to_ascii_lowercase()).filter(|a| !a.is_empty())
}

/// A domain in its Unicode form (Punycode labels decoded), lowercased. Undecodable labels are
/// left as they are, so the result is always usable for display and skeleton comparison.
#[must_use]
pub fn domain_to_unicode(domain: &str) -> String {
    let d = domain.trim().trim_end_matches('.');
    let (unicode, _errors) = idna::domain_to_unicode(d);
    unicode.to_lowercase()
}

/// Whether two ASCII hosts belong to the same site for link-text purposes: equal, or one is a
/// subdomain of the other (`www.` is ignored). Without a public-suffix list this is lenient
/// only towards a host and its own subdomains.
#[must_use]
pub fn same_site(shown: &str, actual: &str) -> bool {
    let a = shown.trim_end_matches('.').trim_start_matches("www.").to_ascii_lowercase();
    let b = actual.trim_end_matches('.').trim_start_matches("www.").to_ascii_lowercase();
    a == b || b.ends_with(&format!(".{a}")) || a.ends_with(&format!(".{b}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cyrillic_domain_becomes_punycode() {
        assert_eq!(domain_to_ascii("p\u{0430}ypal.com").as_deref(), Some("xn--pypal-4ve.com"));
        assert_eq!(domain_to_unicode("xn--pypal-4ve.com"), "p\u{0430}ypal.com");
        assert_eq!(domain_to_ascii("PayPal.COM.").as_deref(), Some("paypal.com"));
        assert_eq!(domain_to_ascii(""), None);
    }

    #[test]
    fn url_host_is_ascii_and_only_for_web_schemes() {
        assert_eq!(url_host("https://login.evil.example/x?y").as_deref(), Some("login.evil.example"));
        assert_eq!(url_host("https://p\u{0430}ypal.com/").as_deref(), Some("xn--pypal-4ve.com"));
        assert_eq!(url_host("mailto:a@b.example"), None);
        assert_eq!(url_host("javascript:alert(1)"), None);
        assert_eq!(url_host("/relative"), None);
    }

    #[test]
    fn shown_host_only_for_url_like_text() {
        assert_eq!(shown_url_host("https://portal.company.example").as_deref(), Some("portal.company.example"));
        assert_eq!(shown_url_host(" www.bank.example/login ").as_deref(), Some("www.bank.example"));
        assert_eq!(shown_url_host("bank.example").as_deref(), Some("bank.example"));
        assert_eq!(shown_url_host("Bấm vào đây"), None);
        assert_eq!(shown_url_host("click here"), None);
        assert_eq!(shown_url_host("version 1.2"), None);
        assert_eq!(shown_url_host("ketoan@company.example"), None);
    }

    #[test]
    fn same_site_accepts_subdomains_only() {
        assert!(same_site("www.company.example", "company.example"));
        assert!(same_site("company.example", "portal.company.example"));
        assert!(!same_site("portal.company.example", "login.evil.example"));
        assert!(!same_site("company.example", "company.example.evil.example"));
    }

    proptest! {
        #[test]
        fn host_helpers_never_panic(s in any::<String>()) {
            let _ = url_host(&s);
            let _ = shown_url_host(&s);
            let _ = domain_to_ascii(&s);
            let _ = domain_to_unicode(&s);
        }
    }
}
