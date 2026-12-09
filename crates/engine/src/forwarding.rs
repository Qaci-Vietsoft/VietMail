//! Server-side mail handling beyond filters: automatic replies (Sieve `vacation`, its own
//! included script) and the audit of automatic forwarding outside the organisation.
//!
//! Forwarding is audited in two places: a saved rule with a `Forward` action, and the Sieve
//! scripts on the server (read after a sync, at most every [`AUDIT_EVERY_MS`]). A `redirect`
//! to an address outside the organisation domains that the user has not confirmed raises a
//! [`ForwardingAlert`] and [`DomainEvent::ExternalForwardingDetected`] once; the alert stays
//! until confirmed or disabled.

use vietmail_core_types::{
    AccountId, EmailAddress, EntityKind, ErrorCode, ForwardingAlert, ForwardingSource, RequiredCapability,
};
use vietmail_model::{
    Action, AutoReply, OrganizationDomains, Rule, VACATION_SCRIPT_NAME, compile_vacation, disable_redirect,
    sieve_redirects,
};
use vietmail_ports::MailBackend;

use crate::api::{CommandResult, DomainEvent, QueryResult};
use crate::core::{Core, put_setting};
use crate::sync::RULES;

const AUTO_REPLY: &str = "auto_reply";
/// Lowercase addresses the user accepted as forwarding targets.
const CONFIRMED: &str = "forwarding/confirmed";
const ALERTS: &str = "forwarding/alerts";
const AUDITED_AT: &str = "forwarding/audited_at";
/// Least time between two reads of the server's scripts.
pub(crate) const AUDIT_EVERY_MS: i64 = 10 * 60_000;

fn forward_targets(rules: &[Rule]) -> Vec<String> {
    rules
        .iter()
        .filter(|r| r.enabled)
        .flat_map(|r| &r.actions)
        .filter_map(|a| match a {
            Action::Forward { to } => Some(to.addr.trim().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

impl Core {
    // ---- automatic replies -----------------------------------------------------------------

    pub(crate) async fn cmd_set_auto_reply(&self, account: AccountId, reply: AutoReply) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        if !rec.capabilities.vacation_sieve {
            // Never answered from the client: two devices (or a loop with another responder)
            // would reply over and over.
            return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AutoReply });
        }
        let policy = self.security_policy(account)?;
        let script = compile_vacation(&reply, &policy.organization_domains)?;
        let backend = self.backend(account)?;
        backend.install_included(VACATION_SCRIPT_NAME, &script).await.inspect_err(|e| self.on_server_error(account, e))?;
        self.commit(account, vec![put_setting(AUTO_REPLY.into(), &reply, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn query_auto_reply(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        let rec = self.record(account)?;
        Ok(QueryResult::AutoReply { reply: self.setting(account, AUTO_REPLY)?, available: rec.capabilities.vacation_sieve })
    }

    // ---- forwarding audit ------------------------------------------------------------------

    fn is_external(&self, account: AccountId, address: &str) -> Result<bool, ErrorCode> {
        let org = OrganizationDomains::new(&self.security_policy(account)?.organization_domains);
        Ok(EmailAddress::new(address).domain().is_none_or(|d| !org.contains(&d)))
    }

    /// Raises an alert (and the event) for each new outside target of `source`.
    fn raise_forwarding(&self, account: AccountId, targets: &[String], source: ForwardingSource) -> Result<(), ErrorCode> {
        let confirmed: Vec<String> = self.setting(account, CONFIRMED)?.unwrap_or_default();
        let mut alerts: Vec<ForwardingAlert> = self.setting(account, ALERTS)?.unwrap_or_default();
        let mut new = Vec::new();
        for t in targets {
            if confirmed.contains(t) || alerts.iter().any(|a| &a.target_address == t) || !self.is_external(account, t)? {
                continue;
            }
            alerts.push(ForwardingAlert { target_address: t.clone(), source, detected_at: self.now() });
            new.push(t.clone());
        }
        if new.is_empty() {
            return Ok(());
        }
        self.commit(account, vec![put_setting(ALERTS.into(), &alerts, Vec::new())?])?;
        for target_address in new {
            self.emit(DomainEvent::ExternalForwardingDetected { account, target_address, source });
        }
        Ok(())
    }

    /// After saving rules: their forwarding outside the organisation.
    pub(crate) fn audit_rules(&self, account: AccountId, rules: &[Rule]) -> Result<(), ErrorCode> {
        self.raise_forwarding(account, &forward_targets(rules), ForwardingSource::LocalRule)
    }

    /// After a sync: the server's scripts, at most every [`AUDIT_EVERY_MS`]. Accounts without
    /// Sieve are skipped. The forwarding of VietMail's own saved rules is known (and audited
    /// when saved); any other `redirect`, in any script, is checked.
    pub(crate) async fn audit_server_forwarding(&self, account: AccountId, backend: &dyn MailBackend) -> Result<(), ErrorCode> {
        let rec = self.record(account)?;
        if !rec.capabilities.sieve {
            return Ok(());
        }
        let now = self.now();
        let last: Option<i64> = self.setting(account, AUDITED_AT)?;
        if last.is_some_and(|t| now.as_millis().saturating_sub(t) < AUDIT_EVERY_MS) {
            return Ok(());
        }
        let scripts = match backend.sieve_scripts().await {
            Ok(s) => s,
            Err(ErrorCode::CapabilityMissing { .. }) => return Ok(()),
            Err(e) => return Err(e),
        };
        self.commit(account, vec![put_setting(AUDITED_AT.into(), &now.as_millis(), Vec::new())?])?;
        let known = forward_targets(&self.setting::<Vec<Rule>>(account, RULES)?.unwrap_or_default());
        let mut found: Vec<String> = Vec::new();
        for script in &scripts {
            for t in sieve_redirects(&script.content) {
                if !known.contains(&t) && !found.contains(&t) {
                    found.push(t);
                }
            }
        }
        // A server redirect that is gone no longer needs an answer.
        let mut alerts: Vec<ForwardingAlert> = self.setting(account, ALERTS)?.unwrap_or_default();
        let before = alerts.len();
        alerts.retain(|a| a.source != ForwardingSource::ServerSieve || found.contains(&a.target_address));
        if alerts.len() != before {
            self.commit(account, vec![put_setting(ALERTS.into(), &alerts, Vec::new())?])?;
        }
        self.raise_forwarding(account, &found, ForwardingSource::ServerSieve)
    }

    pub(crate) fn query_forwarding_alerts(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        self.record(account)?;
        Ok(QueryResult::ForwardingAlerts { alerts: self.setting(account, ALERTS)?.unwrap_or_default() })
    }

    fn take_alert(&self, account: AccountId, target: &str) -> Result<(ForwardingAlert, Vec<ForwardingAlert>), ErrorCode> {
        let mut alerts: Vec<ForwardingAlert> = self.setting(account, ALERTS)?.unwrap_or_default();
        let at = alerts.iter().position(|a| a.target_address == target).ok_or(ErrorCode::NotFound { entity: EntityKind::SieveScript })?;
        let alert = alerts.remove(at);
        Ok((alert, alerts))
    }

    /// The user knows and wants this forwarding: no alert for it again.
    pub(crate) fn cmd_confirm_forwarding(&self, account: AccountId, target: &str) -> Result<CommandResult, ErrorCode> {
        let target = target.trim().to_ascii_lowercase();
        let (_, alerts) = self.take_alert(account, &target)?;
        let mut confirmed: Vec<String> = self.setting(account, CONFIRMED)?.unwrap_or_default();
        if !confirmed.contains(&target) {
            confirmed.push(target);
        }
        self.commit(account, vec![put_setting(ALERTS.into(), &alerts, Vec::new())?, put_setting(CONFIRMED.into(), &confirmed, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    /// Turns the forwarding off: the rule's `Forward` action removed, or every server `redirect`
    /// to the target replaced by `keep` (mail stays delivered here).
    pub(crate) async fn cmd_disable_forwarding(&self, account: AccountId, target: &str) -> Result<CommandResult, ErrorCode> {
        let target = target.trim().to_ascii_lowercase();
        let (alert, alerts) = self.take_alert(account, &target)?;
        match alert.source {
            ForwardingSource::LocalRule => {
                let mut rules: Vec<Rule> = self.setting(account, RULES)?.unwrap_or_default();
                for r in &mut rules {
                    r.actions.retain(|a| !matches!(a, Action::Forward { to } if to.addr.trim().eq_ignore_ascii_case(&target)));
                }
                rules.retain(|r| !r.actions.is_empty());
                self.cmd_save_rules(account, rules).await?;
            }
            ForwardingSource::ServerSieve => {
                let backend = self.backend(account)?;
                let scripts = backend.sieve_scripts().await.inspect_err(|e| self.on_server_error(account, e))?;
                let mut changed = false;
                // Every script, VietMail's rules included: someone with the password can edit it too.
                for s in &scripts {
                    if let Some(fixed) = disable_redirect(&s.content, &target) {
                        backend.put_sieve_script(&s.name, &fixed).await.inspect_err(|e| self.on_server_error(account, e))?;
                        changed = true;
                    }
                }
                if !changed {
                    return Err(ErrorCode::NotFound { entity: EntityKind::SieveScript });
                }
            }
        }
        self.commit(account, vec![put_setting(ALERTS.into(), &alerts, Vec::new())?])?;
        Ok(CommandResult::Done)
    }
}
