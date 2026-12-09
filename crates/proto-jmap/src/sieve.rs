//! JMAP Sieve (RFC 9661): install the generated rules script beside the user's own scripts.
//!
//! The rules live in their own script ([`RULES_SCRIPT`], content from `model::compile_sieve`).
//! The *active* script (often the user's vacation script) only gains an `include` line
//! (RFC 6609); it is never replaced or deactivated (folders-labels-rules spec).

use serde_json::{Map, Value, json};
use vietmail_core_types::ErrorCode;

use crate::{ERR, is_valid_id};

/// Name of the script holding VietMail's rules.
pub const RULES_SCRIPT: &str = "vietmail-rules";
/// Name of the active script created when the account has none.
pub const MAIN_SCRIPT: &str = "vietmail-main";

/// One stored script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SieveScript {
    pub id: String,
    pub name: String,
    pub blob_id: String,
    pub is_active: bool,
}

#[must_use]
pub fn script_get(account: &str) -> Value {
    json!({ "accountId": account, "ids": null })
}

/// # Errors
/// `protocol_violation` when malformed.
pub fn parse_scripts(args: &Map<String, Value>) -> Result<Vec<SieveScript>, ErrorCode> {
    let list = args.get("list").and_then(Value::as_array).ok_or(ERR)?;
    list.iter()
        .map(|s| {
            let id = s.get("id").and_then(Value::as_str).filter(|x| is_valid_id(x)).ok_or(ERR)?;
            let blob = s.get("blobId").and_then(Value::as_str).filter(|x| is_valid_id(x)).ok_or(ERR)?;
            Ok(SieveScript {
                id: id.to_owned(),
                name: s.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                blob_id: blob.to_owned(),
                is_active: s.get("isActive").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// What installing the rules requires, given the scripts on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesInstallPlan {
    /// Existing rules script to update (else create one).
    pub rules_script: Option<String>,
    /// The active script whose content must gain the `include` (download, patch, re-upload);
    /// `None`: create [`MAIN_SCRIPT`] holding just the include and activate it.
    pub active_script: Option<SieveScript>,
}

/// Plans the installation.
#[must_use]
pub fn plan_rules_install(scripts: &[SieveScript]) -> RulesInstallPlan {
    plan_install(scripts, RULES_SCRIPT)
}

/// Plans installing the personal script `name` (`rules_script`: its id when it exists).
#[must_use]
pub fn plan_install(scripts: &[SieveScript], name: &str) -> RulesInstallPlan {
    let rules_script = scripts.iter().find(|s| s.name == name).map(|s| s.id.clone());
    // If one of VietMail's own scripts was somehow made active, a main script must take over.
    let active_script = scripts.iter().find(|s| s.is_active && s.name != name && s.name != RULES_SCRIPT).cloned();
    RulesInstallPlan { rules_script, active_script }
}

/// `SieveScript/set` writing the rules script content (uploaded as `blob_id`).
#[must_use]
pub fn set_rules_script(account: &str, existing: Option<&str>, blob_id: &str) -> Value {
    set_named_script(account, existing, RULES_SCRIPT, blob_id)
}

/// `SieveScript/set` writing script `name` (updated when `existing`, else created inactive).
#[must_use]
pub fn set_named_script(account: &str, existing: Option<&str>, name: &str, blob_id: &str) -> Value {
    match existing {
        Some(id) => json!({ "accountId": account, "update": { id: { "blobId": blob_id } } }),
        None => json!({ "accountId": account, "create": { "script": { "name": name, "blobId": blob_id } } }),
    }
}

/// `SieveScript/set` replacing the active script's content with the include-patched version.
/// The script stays active: no `onSuccessActivateScript` / deactivate.
#[must_use]
pub fn update_script_content(account: &str, id: &str, blob_id: &str) -> Value {
    json!({ "accountId": account, "update": { id: { "blobId": blob_id } } })
}

/// `SieveScript/set` creating and activating [`MAIN_SCRIPT`] (no active script existed).
#[must_use]
pub fn create_main_script(account: &str, blob_id: &str) -> Value {
    json!({
        "accountId": account,
        "create": { "main": { "name": MAIN_SCRIPT, "blobId": blob_id } },
        "onSuccessActivateScript": "#main"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(id: &str, name: &str, active: bool) -> SieveScript {
        SieveScript { id: id.into(), name: name.into(), blob_id: format!("b{id}"), is_active: active }
    }

    /// folders-labels-rules › Tạo bộ lọc mà không ghi đè kịch bản vacation (JMAP Sieve plan).
    #[test]
    fn vacation_stays_active_and_only_gains_an_include() {
        let plan = plan_rules_install(&[script("S1", "vacation", true)]);
        assert_eq!(plan.rules_script, None);
        assert_eq!(plan.active_script, Some(script("S1", "vacation", true)));
        let upd = update_script_content("a1", "S1", "Bnew");
        assert_eq!(upd, json!({"accountId": "a1", "update": {"S1": {"blobId": "Bnew"}}}));
        assert!(upd.get("onSuccessActivateScript").is_none() && upd.get("onSuccessDeactivateScript").is_none());
        assert_eq!(
            set_rules_script("a1", None, "Brules"),
            json!({"accountId": "a1", "create": {"script": {"name": "vietmail-rules", "blobId": "Brules"}}})
        );
    }

    #[test]
    fn existing_rules_script_is_updated_and_missing_main_is_created() {
        let plan = plan_rules_install(&[script("R", RULES_SCRIPT, false)]);
        assert_eq!(plan, RulesInstallPlan { rules_script: Some("R".into()), active_script: None });
        assert_eq!(create_main_script("a1", "B")["onSuccessActivateScript"], "#main");
        let parsed = parse_scripts(
            json!({"list": [{"id": "S1", "name": "vacation", "blobId": "B1", "isActive": true}]}).as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(parsed, vec![SieveScript { id: "S1".into(), name: "vacation".into(), blob_id: "B1".into(), is_active: true }]);
    }
}
