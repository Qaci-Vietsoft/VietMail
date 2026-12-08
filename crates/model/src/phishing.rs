//! Phishing indicators (spam-phishing-defense spec): look-alike sender domains, addresses
//! hidden in display names, and links whose visible URL is not where they go.

use std::collections::{HashMap, HashSet};

use vietmail_confusables::skeleton;
use vietmail_core_types::{DisplayBlock, EmailAddress, Inline, PhishingWarning};
use vietmail_link::{domain_to_ascii, domain_to_unicode, same_site, shown_url_host, url_host};

/// Domains the user already corresponds with (Contacts and recipients found in `Sent`).
#[derive(Debug, Clone, Default)]
pub struct KnownCorrespondents {
    /// ASCII (Punycode) form.
    domains: HashSet<String>,
    /// TR39 skeleton of the Unicode form → the known domain (Unicode form, for display).
    skeletons: HashMap<String, String>,
}

impl KnownCorrespondents {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Learns the domain of `address`.
    pub fn add_address(&mut self, address: &EmailAddress) {
        if let Some(domain) = address.domain() {
            self.add_domain(&domain);
        }
    }

    /// Learns a domain (Unicode or Punycode form).
    pub fn add_domain(&mut self, domain: &str) {
        let Some(ascii) = domain_to_ascii(domain) else { return };
        let unicode = domain_to_unicode(&ascii);
        self.skeletons.entry(skeleton(&unicode)).or_insert_with(|| unicode.clone());
        self.domains.insert(ascii);
    }

    /// Builds the set from addresses.
    pub fn from_addresses<'a>(addresses: impl IntoIterator<Item = &'a EmailAddress>) -> Self {
        let mut known = Self::new();
        for a in addresses {
            known.add_address(a);
        }
        known
    }
}

/// Warnings about the sender: a homograph of a known domain, or a display name that carries a
/// different address than the real one.
#[must_use]
pub fn check_sender(from: &EmailAddress, known: &KnownCorrespondents) -> Vec<PhishingWarning> {
    let mut out = Vec::new();
    if let Some(ascii) = from.domain().and_then(|d| domain_to_ascii(&d))
        && !known.domains.contains(&ascii)
        && let Some(resembles) = known.skeletons.get(&skeleton(&domain_to_unicode(&ascii)))
    {
        out.push(PhishingWarning::HomographDomain { actual_ascii: ascii, resembles: resembles.clone() });
    }
    if let Some(shown) = from.name.as_deref().and_then(address_in_display_name)
        && !shown.eq_ignore_ascii_case(from.addr.trim())
    {
        out.push(PhishingWarning::DisplayNameAddressMismatch { shown, actual: from.addr.trim().to_owned() });
    }
    out
}

/// An address-looking word in a display name (`"support@bank.example" <evil@x.example>`).
fn address_in_display_name(name: &str) -> Option<String> {
    name.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '(' | ')' | '"' | '\'' | ',' | ';' | '[' | ']'))
        .find(|w| w.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.')))
        .map(|w| w.trim_end_matches('.').to_owned())
}

/// The warning for one link, if its visible text names another site than its `href`.
#[must_use]
pub fn check_link(text: &str, href: &str) -> Option<PhishingWarning> {
    let shown = shown_url_host(text)?;
    let actual = url_host(href)?;
    (!same_site(&shown, &actual))
        .then_some(PhishingWarning::LinkDomainMismatch { shown_domain: shown, actual_domain: actual })
}

/// [`check_link`] over every link of a display tree, without duplicates.
#[must_use]
pub fn check_links(blocks: &[DisplayBlock]) -> Vec<PhishingWarning> {
    let mut out: Vec<PhishingWarning> = Vec::new();
    let mut stack: Vec<&DisplayBlock> = blocks.iter().collect();
    while let Some(block) = stack.pop() {
        match block {
            DisplayBlock::Paragraph { inlines } | DisplayBlock::Heading { inlines, .. } => {
                for inline in inlines {
                    if let Inline::Link { text, href } = inline
                        && let Some(w) = check_link(text, href)
                        && !out.contains(&w)
                    {
                        out.push(w);
                    }
                }
            }
            DisplayBlock::Quote { blocks } => stack.extend(blocks),
            DisplayBlock::List { items, .. } => stack.extend(items.iter().flat_map(|i| &i.blocks)),
            DisplayBlock::Table { rows } => stack.extend(rows.iter().flatten().flatten()),
            _ => {}
        }
    }
    out
}

/// Every phishing warning of a message: sender first, then links.
#[must_use]
pub fn analyze_message(
    from: &EmailAddress,
    blocks: &[DisplayBlock],
    known: &KnownCorrespondents,
) -> Vec<PhishingWarning> {
    let mut out = check_sender(from, known);
    out.extend(check_links(blocks));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietmail_core_types::TextStyle;

    fn known() -> KnownCorrespondents {
        KnownCorrespondents::from_addresses(&[
            EmailAddress::new("billing@paypal.com"),
            EmailAddress::new("ketoan@company.example"),
        ])
    }

    #[test]
    fn cyrillic_homograph_of_a_known_domain_is_flagged_with_its_punycode() {
        let from = EmailAddress::with_name("PayPal", "service@p\u{0430}ypal.com");
        assert_eq!(
            check_sender(&from, &known()),
            vec![PhishingWarning::HomographDomain {
                actual_ascii: "xn--pypal-4ve.com".into(),
                resembles: "paypal.com".into()
            }]
        );
        // Already in Punycode form: same verdict.
        let from = EmailAddress::new("service@xn--pypal-4ve.com");
        assert!(matches!(check_sender(&from, &known()).as_slice(), [PhishingWarning::HomographDomain { .. }]));
    }

    #[test]
    fn ascii_look_alikes_and_genuine_domains() {
        let fake = EmailAddress::new("a@paypa1.com");
        assert!(matches!(check_sender(&fake, &known()).as_slice(), [PhishingWarning::HomographDomain { .. }]));
        assert!(check_sender(&EmailAddress::new("x@PayPal.com"), &known()).is_empty());
        assert!(check_sender(&EmailAddress::new("x@unrelated.example"), &known()).is_empty());
    }

    #[test]
    fn display_name_hiding_another_address() {
        let from = EmailAddress::with_name("ketoan@company.example (Kế toán)", "attacker@evil.example");
        assert_eq!(
            check_sender(&from, &known()),
            vec![PhishingWarning::DisplayNameAddressMismatch {
                shown: "ketoan@company.example".into(),
                actual: "attacker@evil.example".into()
            }]
        );
        let honest = EmailAddress::with_name("ketoan@company.example", "KeToan@company.example");
        assert!(check_sender(&honest, &known()).is_empty());
    }

    #[test]
    fn link_text_url_pointing_elsewhere_is_flagged() {
        assert_eq!(
            check_link("https://portal.company.example", "https://login.evil.example/x"),
            Some(PhishingWarning::LinkDomainMismatch {
                shown_domain: "portal.company.example".into(),
                actual_domain: "login.evil.example".into()
            })
        );
        assert_eq!(check_link("https://portal.company.example", "https://portal.company.example/a"), None);
        assert_eq!(check_link("Đăng nhập tại đây", "https://login.evil.example"), None);
        assert_eq!(check_link("www.company.example", "https://company.example/"), None);
    }

    #[test]
    fn links_are_checked_throughout_the_display_tree() {
        let link =
            Inline::Link { text: "https://portal.company.example".into(), href: "https://login.evil.example".into() };
        let para = DisplayBlock::Paragraph {
            inlines: vec![Inline::Text { text: "Vào ".into(), style: TextStyle::default() }, link.clone()],
        };
        let blocks = vec![
            DisplayBlock::Quote { blocks: vec![para.clone()] },
            DisplayBlock::Table { rows: vec![vec![vec![para]]] },
        ];
        let warnings = analyze_message(&EmailAddress::new("a@company.example"), &blocks, &known());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }
}
