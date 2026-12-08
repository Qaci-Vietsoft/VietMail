//! Server discovery from DNS SRV records (RFC 6186, implicit TLS preferred per RFC 8314).
//!
//! The result is a proposal for the user to confirm: DNS is unauthenticated, but whatever host
//! it names must still present a certificate valid for that name.

use vietmail_core_types::{EmailAddress, ErrorCode, InputField};

use crate::stream::{Endpoint, Security};

/// One SRV answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    /// Target host without the trailing dot; `"."` (empty here) means "service not offered".
    pub target: String,
}

/// What discovery found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discovery {
    /// Both services found: show them to the user for confirmation.
    Found { imap: Endpoint, submission: Endpoint },
    /// No usable records: ask for the settings by hand.
    ManualRequired,
}

/// The four RFC 6186 service labels, in preference order per protocol.
const IMAP_SERVICES: [(&str, Security); 2] = [("_imaps._tcp", Security::ImplicitTls), ("_imap._tcp", Security::StartTls)];
const SUBMISSION_SERVICES: [(&str, Security); 2] =
    [("_submissions._tcp", Security::ImplicitTls), ("_submission._tcp", Security::StartTls)];

/// The best usable target of one service: lowest priority, then highest weight (deterministic,
/// so the user always sees the same proposal). `None` when the set is empty or the domain
/// explicitly opts out with target `"."` (RFC 2782).
#[must_use]
pub fn best_target(records: &[SrvRecord], security: Security) -> Option<Endpoint> {
    if records.iter().any(|r| r.target.is_empty()) && records.len() == 1 {
        return None;
    }
    records
        .iter()
        .filter(|r| !r.target.is_empty() && r.port != 0 && is_host_name(&r.target))
        .min_by(|a, b| a.priority.cmp(&b.priority).then(b.weight.cmp(&a.weight)).then(a.target.cmp(&b.target)))
        .map(|r| Endpoint { host: r.target.to_ascii_lowercase(), port: r.port, security })
}

/// LDH host name check (what a TLS certificate can be issued for).
fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

/// Picks IMAP and submission from the answers of each service label (in [`IMAP_SERVICES`] /
/// [`SUBMISSION_SERVICES`] order).
#[must_use]
pub fn decide(imap: &[Vec<SrvRecord>; 2], submission: &[Vec<SrvRecord>; 2]) -> Discovery {
    let pick = |sets: &[Vec<SrvRecord>; 2], services: &[(&str, Security); 2]| {
        sets.iter().zip(services).find_map(|(records, (_, sec))| best_target(records, *sec))
    };
    match (pick(imap, &IMAP_SERVICES), pick(submission, &SUBMISSION_SERVICES)) {
        (Some(imap), Some(submission)) => Discovery::Found { imap, submission },
        _ => Discovery::ManualRequired,
    }
}

/// Looks up the SRV records for `address`'s domain.
///
/// # Errors
/// `invalid_input { address }` for an address without a usable domain;
/// `network_unavailable` when DNS itself cannot be reached (not when records are absent).
pub async fn discover(address: &EmailAddress) -> Result<Discovery, ErrorCode> {
    let domain = address
        .addr
        .rsplit_once('@')
        .map(|(_, d)| d.trim_end_matches('.').to_ascii_lowercase())
        .filter(|d| is_host_name(d) && d.contains('.'))
        .ok_or(ErrorCode::InvalidInput { field: InputField::Address })?;
    let resolver = hickory_resolver::TokioResolver::builder_tokio()
        .map_err(|_| ErrorCode::NetworkUnavailable)?
        .build()
        .map_err(|_| ErrorCode::NetworkUnavailable)?;
    let mut imap: [Vec<SrvRecord>; 2] = Default::default();
    let mut submission: [Vec<SrvRecord>; 2] = Default::default();
    for (slots, services) in [(&mut imap, &IMAP_SERVICES), (&mut submission, &SUBMISSION_SERVICES)] {
        for (slot, (label, _)) in slots.iter_mut().zip(services) {
            *slot = lookup(&resolver, &format!("{label}.{domain}.")).await?;
        }
    }
    Ok(decide(&imap, &submission))
}

async fn lookup(resolver: &hickory_resolver::TokioResolver, name: &str) -> Result<Vec<SrvRecord>, ErrorCode> {
    match resolver.srv_lookup(name).await {
        Ok(lookup) => Ok(lookup
            .answers()
            .iter()
            .filter_map(|r| match &r.data {
                hickory_resolver::proto::rr::RData::SRV(srv) => Some(SrvRecord {
                    priority: srv.priority,
                    weight: srv.weight,
                    port: srv.port,
                    target: if srv.target.is_root() {
                        String::new()
                    } else {
                        srv.target.to_ascii().trim_end_matches('.').to_owned()
                    },
                }),
                _ => None,
            })
            .collect()),
        Err(e) if e.is_no_records_found() || e.is_nx_domain() => Ok(Vec::new()),
        Err(_) => Err(ErrorCode::NetworkUnavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(priority: u16, weight: u16, port: u16, target: &str) -> SrvRecord {
        SrvRecord { priority, weight, port, target: target.into() }
    }

    /// multi-account › Tự động phát hiện máy chủ qua bản ghi DNS SRV (records published).
    #[test]
    fn srv_records_yield_host_port_and_tls_mode() {
        let imap = [vec![rec(10, 0, 993, "imap.company.example"), rec(5, 0, 993, "IMAP1.company.example")], vec![]];
        let submission = [vec![rec(0, 1, 465, "smtp.company.example")], vec![rec(0, 0, 587, "smtp.company.example")]];
        assert_eq!(
            decide(&imap, &submission),
            Discovery::Found {
                imap: Endpoint { host: "imap1.company.example".into(), port: 993, security: Security::ImplicitTls },
                submission: Endpoint { host: "smtp.company.example".into(), port: 465, security: Security::ImplicitTls },
            }
        );
    }

    #[test]
    fn starttls_services_are_the_fallback() {
        let imap = [vec![], vec![rec(0, 0, 143, "mail.company.example")]];
        let submission = [vec![], vec![rec(0, 0, 587, "mail.company.example")]];
        let Discovery::Found { imap, submission } = decide(&imap, &submission) else { panic!("expected endpoints") };
        assert_eq!((imap.security, submission.port), (Security::StartTls, 587));
    }

    /// multi-account › Tự động phát hiện máy chủ qua bản ghi DNS SRV (no valid record → manual).
    #[test]
    fn missing_or_opted_out_records_require_manual_setup() {
        assert_eq!(decide(&[vec![], vec![]], &[vec![], vec![]]), Discovery::ManualRequired);
        let opted_out = [vec![rec(0, 0, 0, "")], vec![]];
        let sub = [vec![rec(0, 0, 465, "smtp.company.example")], vec![]];
        assert_eq!(decide(&opted_out, &sub), Discovery::ManualRequired);
        let junk = [vec![rec(0, 0, 993, "bad host!")], vec![]];
        assert_eq!(decide(&junk, &sub), Discovery::ManualRequired);
    }

    #[tokio::test]
    async fn address_without_domain_is_invalid_input() {
        let addr = EmailAddress { name: None, addr: "nobody".into() };
        assert_eq!(discover(&addr).await, Err(ErrorCode::InvalidInput { field: InputField::Address }));
    }
}
