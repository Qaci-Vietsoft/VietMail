//! Phishing indicators (spam-phishing-defense spec): senders outside the organisation,
//! look-alike sender domains, addresses hidden in display names, and links whose visible URL is
//! not where they go.

use std::collections::{HashMap, HashSet};

use vietmail_confusables::skeleton;
use vietmail_core_types::{DisplayBlock, EmailAddress, Inline, PhishingWarning};
use vietmail_link::{domain_to_ascii, domain_to_unicode, same_site, shown_url_host, url_host};

/// Domains, people and senders the user already corresponds with.
#[derive(Debug, Clone, Default)]
pub struct KnownCorrespondents {
    /// ASCII (Punycode) form.
    domains: HashSet<String>,
    /// TR39 skeleton of the Unicode form → the known domain (Unicode form, for display).
    skeletons: HashMap<String, String>,
    /// [`EmailAddress::key`] of everyone the user wrote to.
    written_to: HashSet<String>,
    /// [`name_key`] → the addresses of the people the user wrote to under that name.
    people: HashMap<String, Vec<EmailAddress>>,
    /// [`name_key`] → the addresses, on a domain of their own, that wrote under that name.
    senders: HashMap<String, Vec<EmailAddress>>,
    /// [`name_key`] → the public mailboxes that wrote under that name, and how many messages.
    public_senders: HashMap<String, Vec<(EmailAddress, u32)>>,
}

/// Messages after which the owner of a public mailbox is somebody the user knows.
const FAMILIAR_AFTER: u32 = 3;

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

    /// Learns someone the user wrote to: address, domain and display name.
    pub fn add_correspondent(&mut self, address: &EmailAddress) {
        self.add_address(address);
        self.written_to.insert(address.key());
        if let Some(key) = address.name.as_deref().map(name_key).filter(|k| k.contains(' ')) {
            // One word ("Hoa") is shared by too many people to mean anybody.
            remember(self.people.entry(key).or_default(), address);
        }
    }

    /// Learns the display name of the sender of one received message. A public mailbox proves
    /// nothing about a name, so its owner counts only after [`FAMILIAR_AFTER`] messages, under
    /// a name of more than one word.
    pub fn add_sender(&mut self, address: &EmailAddress) {
        let Some(domain) = address.domain() else { return };
        let Some(key) = address.name.as_deref().map(name_key).filter(|k| !k.is_empty()) else { return };
        if is_public_mailbox(&domain) {
            if key.contains(' ') {
                let known = self.public_senders.entry(key).or_default();
                match known.iter_mut().find(|(a, _)| a.same_mailbox(address)) {
                    Some((_, messages)) => *messages = messages.saturating_add(1),
                    None => known.push((address.clone(), 1)),
                }
            }
        } else {
            remember(self.senders.entry(key).or_default(), address);
        }
    }

    /// The address `from`'s display name is known from, when `from` is somebody else.
    fn known_under_name(&self, from: &EmailAddress) -> Option<&EmailAddress> {
        if self.written_to.contains(&from.key()) {
            return None;
        }
        let key = name_key(from.name.as_deref()?);
        let domain = from.domain()?;
        let public = is_public_mailbox(&domain);
        let elsewhere = |known: &[EmailAddress]| {
            !known.iter().any(|k| {
                k.same_mailbox(from) || (!public && k.domain().is_some_and(|d| same_site(&d, &domain)))
            })
        };
        // Companies write from several domains: their name is suspect on a public mailbox only.
        let senders = self.senders.get(&key).filter(|_| public);
        let known = [self.people.get(&key), senders].into_iter().flatten().find(|known| elsewhere(known));
        if let Some(known) = known {
            return known.first();
        }
        let familiar = |(_, messages): &&(EmailAddress, u32)| *messages >= FAMILIAR_AFTER;
        let regulars = self.public_senders.get(&key)?;
        if regulars.iter().filter(familiar).any(|(a, _)| a.same_mailbox(from)) {
            return None;
        }
        regulars.iter().find(familiar).map(|(a, _)| a)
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

fn remember(known: &mut Vec<EmailAddress>, address: &EmailAddress) {
    if !known.iter().any(|k| k.same_mailbox(address)) {
        known.push(address.clone());
    }
}

/// A display name for comparison: case, spacing and look-alike letters do not count.
fn name_key(name: &str) -> String {
    skeleton(&name.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Mailbox providers where anybody can open an address under any name.
fn is_public_mailbox(domain: &str) -> bool {
    matches!(
        domain,
        "gmail.com"
            | "googlemail.com"
            | "outlook.com"
            | "outlook.com.vn"
            | "hotmail.com"
            | "live.com"
            | "msn.com"
            | "yahoo.com"
            | "yahoo.com.vn"
            | "ymail.com"
            | "icloud.com"
            | "me.com"
            | "aol.com"
            | "gmx.com"
            | "mail.com"
            | "proton.me"
            | "protonmail.com"
            | "zoho.com"
            | "yandex.com"
    )
}

/// The domains of the user's organisation (an account setting, by default the account's own
/// domain). Mail from one of them, or from one of their subdomains, is internal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrganizationDomains {
    /// ASCII (Punycode) form, lowercase.
    domains: Vec<String>,
}

impl OrganizationDomains {
    /// The valid domains among `domains` (Unicode or Punycode form; anything that is not a
    /// host name with at least two labels is ignored).
    pub fn new<S: AsRef<str>>(domains: impl IntoIterator<Item = S>) -> Self {
        let mut out: Vec<String> = Vec::new();
        for d in domains {
            if let Some(ascii) = domain_to_ascii(d.as_ref()).filter(|a| is_host_name(a))
                && !out.contains(&ascii)
            {
                out.push(ascii);
            }
        }
        Self { domains: out }
    }

    /// No domain configured: nobody can be told apart as external.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    /// Whether `domain` (any form) is one of the organisation's domains or a subdomain of one.
    /// `evilcompany.edu.vn` is not a subdomain of `company.edu.vn`.
    #[must_use]
    pub fn contains(&self, domain: &str) -> bool {
        domain_to_ascii(domain).is_some_and(|d| {
            self.domains.iter().any(|org| d == *org || d.strip_suffix(org.as_str()).is_some_and(|sub| sub.ends_with('.')))
        })
    }

    /// The domains, ASCII form.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.domains
    }
}

/// Letters, digits and inner hyphens in each label, at least two labels (`company.edu.vn`).
fn is_host_name(ascii: &str) -> bool {
    const MAX_LABEL: usize = 63;
    ascii.contains('.')
        && ascii.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= MAX_LABEL
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// [`PhishingWarning::ExternalSender`] when `from` is outside the organisation. Nothing when no
/// organisation domain is configured, or the address has no domain part.
#[must_use]
pub fn check_external_sender(from: &EmailAddress, org: &OrganizationDomains) -> Option<PhishingWarning> {
    let domain = from.domain()?;
    if org.is_empty() || org.contains(&domain) {
        return None;
    }
    // An invalid domain is still external; it is reported as written (lowercase).
    let sender_domain = domain_to_ascii(&domain).unwrap_or(domain);
    Some(PhishingWarning::ExternalSender { sender_domain })
}

/// Warnings about the sender: a homograph of a known domain, a display name that carries a
/// different address than the real one, or the name of somebody known at another address.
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
    if let Some(known) = known.known_under_name(from) {
        out.push(PhishingWarning::KnownNameOtherAddress {
            name: from.name.as_deref().unwrap_or_default().trim().to_owned(),
            known: known.addr.trim().to_owned(),
            actual: from.addr.trim().to_owned(),
        });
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

/// Every phishing warning of a message: external sender first, then the other sender
/// warnings, then links.
#[must_use]
pub fn analyze_message(
    from: &EmailAddress,
    blocks: &[DisplayBlock],
    org: &OrganizationDomains,
    known: &KnownCorrespondents,
) -> Vec<PhishingWarning> {
    let mut out: Vec<PhishingWarning> = check_external_sender(from, org).into_iter().collect();
    out.extend(check_sender(from, known));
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
    fn a_company_name_on_a_public_mailbox_is_flagged() {
        let mut known = KnownCorrespondents::new();
        known.add_sender(&EmailAddress::with_name("TikTok", "noreply@account.tiktok.com"));
        known.add_sender(&EmailAddress::with_name("Shop A", "shop.a@gmail.com"));
        let warnings = |name: &str, addr: &str| check_sender(&EmailAddress::with_name(name, addr), &known);
        assert_eq!(
            warnings("TikTok", "someone@gmail.com"),
            vec![PhishingWarning::KnownNameOtherAddress {
                name: "TikTok".into(),
                known: "noreply@account.tiktok.com".into(),
                actual: "someone@gmail.com".into()
            }]
        );
        // Case, spacing and a Cyrillic "о" do not hide it.
        assert_eq!(warnings("  TIKT\u{043e}k ", "someone@gmail.com").len(), 1);
        // The company's own addresses, and another domain of its own.
        assert!(warnings("TikTok", "noreply@account.tiktok.com").is_empty());
        assert!(warnings("TikTok", "ads@tiktokglobal.example").is_empty());
        // A name only known from a public mailbox proves nothing.
        assert!(warnings("Shop A", "shop.b@gmail.com").is_empty());
        assert!(warnings("Người lạ", "someone@gmail.com").is_empty());
    }

    #[test]
    fn the_name_of_somebody_who_often_writes_from_a_public_mailbox_is_flagged() {
        let mut known = KnownCorrespondents::new();
        let friend = EmailAddress::with_name("Nguyễn Tuấn Anh", "tuananh@gmail.com");
        let fake = EmailAddress::with_name("nguyễn tuấn anh", "tuananh.2@gmail.com");
        known.add_sender(&fake);
        for _ in 1..FAMILIAR_AFTER {
            known.add_sender(&friend);
        }
        assert!(check_sender(&fake, &known).is_empty(), "two messages do not make somebody known");
        known.add_sender(&friend);
        assert!(matches!(
            check_sender(&fake, &known).as_slice(),
            [PhishingWarning::KnownNameOtherAddress { known, .. }] if known == "tuananh@gmail.com"
        ));
        assert_eq!(check_sender(&EmailAddress::with_name("Nguyễn Tuấn Anh", "x@la.example"), &known).len(), 1);
        assert!(check_sender(&friend, &known).is_empty());
        // Somebody else of the same name who writes as often is known too.
        for _ in 1..FAMILIAR_AFTER {
            known.add_sender(&fake);
        }
        assert!(check_sender(&fake, &known).is_empty() && check_sender(&friend, &known).is_empty());
        // One word is shared by too many people.
        for _ in 0..FAMILIAR_AFTER {
            known.add_sender(&EmailAddress::with_name("Hoa", "hoa@gmail.com"));
        }
        assert!(check_sender(&EmailAddress::with_name("Hoa", "hoa.2@gmail.com"), &known).is_empty());
    }

    #[test]
    fn the_name_of_a_person_written_to_is_flagged_at_another_address() {
        let mut known = KnownCorrespondents::new();
        known.add_correspondent(&EmailAddress::with_name("Trần Thị Bình", "binh.tran@partner.example"));
        known.add_correspondent(&EmailAddress::with_name("Lê Minh", "leminh@gmail.com"));
        known.add_correspondent(&EmailAddress::new("binh.rieng@gmail.com"));
        known.add_correspondent(&EmailAddress::with_name("Hoa", "hoa@partner.example"));
        let flagged = |name: &str, addr: &str| {
            check_sender(&EmailAddress::with_name(name, addr), &known)
                .iter()
                .any(|w| matches!(w, PhishingWarning::KnownNameOtherAddress { .. }))
        };
        assert!(flagged("Trần Thị Bình", "binh@evil.example"));
        assert!(flagged("Lê Minh", "leminh.2@gmail.com"), "same public provider, another person");
        assert!(!flagged("Trần Thị Bình", "BINH.TRAN@partner.example"));
        assert!(!flagged("Trần Thị Bình", "binh@mail.partner.example"), "the same organisation");
        assert!(!flagged("Trần Thị Bình", "binh.rieng@gmail.com"), "an address the user wrote to");
        assert!(!flagged("Hoa", "hoa@other.example"), "one word is not a person");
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
        let org = OrganizationDomains::new(["company.example"]);
        let warnings = analyze_message(&EmailAddress::new("a@company.example"), &blocks, &org, &known());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    /// spam-phishing-defense › Cảnh báo người gửi bên ngoài tổ chức.
    #[test]
    fn sender_outside_the_organisation_domains_is_external() {
        let org = OrganizationDomains::new(["company.edu.vn"]);
        assert_eq!(
            check_external_sender(&EmailAddress::new("partner@gmail.com"), &org),
            Some(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() })
        );
        // The organisation's own domain and its subdomains are internal, whatever the case.
        assert_eq!(check_external_sender(&EmailAddress::new("an@Company.EDU.vn"), &org), None);
        assert_eq!(check_external_sender(&EmailAddress::new("pdt@mail.company.edu.vn"), &org), None);
        // A domain that merely ends with the same letters is not a subdomain.
        assert_eq!(
            check_external_sender(&EmailAddress::new("x@evilcompany.edu.vn"), &org),
            Some(PhishingWarning::ExternalSender { sender_domain: "evilcompany.edu.vn".into() })
        );
        // IDN senders are named in Punycode form.
        assert_eq!(
            check_external_sender(&EmailAddress::new("x@trường.vn"), &org),
            Some(PhishingWarning::ExternalSender { sender_domain: "xn--trng-rib8295b.vn".into() })
        );
        // Several organisation domains; none configured means no verdict.
        let two = OrganizationDomains::new(["company.edu.vn", "partner.vn", "not a domain!", "localhost", "-x.vn"]);
        assert_eq!(two.as_slice(), ["company.edu.vn", "partner.vn"]);
        assert_eq!(check_external_sender(&EmailAddress::new("a@partner.vn"), &two), None);
        assert_eq!(check_external_sender(&EmailAddress::new("a@gmail.com"), &OrganizationDomains::default()), None);
        // External first, then the other sender warnings.
        let from = EmailAddress::with_name("ketoan@company.example", "attacker@evil.example");
        let w = analyze_message(&from, &[], &OrganizationDomains::new(["company.example"]), &known());
        assert!(matches!(
            w.as_slice(),
            [PhishingWarning::ExternalSender { .. }, PhishingWarning::DisplayNameAddressMismatch { .. }]
        ));
    }
}
