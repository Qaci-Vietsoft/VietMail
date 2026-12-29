//! `cargo xtask layers`: the one-way dependency rule of the workspace (design.md, Architecture).
//!
//! A crate at layer N may depend only on crates at layers below N, plus the explicitly listed
//! same-layer edges below. Apps and tooling are exempt but may never be depended upon. Every
//! crate of L0–L4 must also carry `#![forbid(unsafe_code)]`.
//!
//! The rule engine runs on a small model (unit-tested); `model_from_metadata` builds that model
//! from `cargo metadata`.

use serde_json::Value;

/// Where a workspace crate sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Layer(u8),
    /// Composition roots and tooling: may depend on anything; nothing may depend on them.
    Exempt,
}

/// The layering table (package names).
pub const TABLE: &[(&str, Class)] = &[
    ("vietmail-core-types", Class::Layer(0)),
    ("vietmail-ports", Class::Layer(0)),
    ("vietmail-link", Class::Layer(0)),
    ("vietmail-confusables", Class::Layer(0)),
    ("mailcraft-names", Class::Layer(0)),
    ("mailcraft-link", Class::Layer(0)),
    ("vietmail-model", Class::Layer(1)),
    ("mailcraft-html", Class::Layer(1)),
    ("vietmail-html-blocks", Class::Layer(1)),
    ("vietmail-search-index", Class::Layer(1)),
    ("vietmail-attachment-text", Class::Layer(1)),
    ("vietmail-mime-codec", Class::Layer(2)),
    ("vietmail-smime", Class::Layer(2)),
    ("vietmail-openpgp", Class::Layer(2)),
    ("vietmail-proto-jmap", Class::Layer(2)),
    ("vietmail-proto-imap-smtp", Class::Layer(2)),
    ("vietmail-net", Class::Layer(3)),
    ("vietmail-storage", Class::Layer(3)),
    ("vietmail-engine", Class::Layer(4)),
    ("vietmail-platform-win", Class::Layer(5)),
    ("vietmail-host", Class::Layer(5)),
    // L6 is reserved for the swappable frontend (`vietmail-ui-egui`, task 6.2).
    ("vietmail-ui-egui", Class::Layer(6)),
    ("vietmail-cli", Class::Exempt),
    ("vietmail-mcp", Class::Exempt),
    ("xtask", Class::Exempt),
];

/// The only allowed same-layer dependencies (from, to). Everything else must point downward.
pub const SAME_LAYER_EDGES: &[(&str, &str)] = &[
    ("vietmail-ports", "vietmail-core-types"),
    ("vietmail-link", "vietmail-core-types"),
    ("mailcraft-link", "mailcraft-names"),
    ("vietmail-confusables", "vietmail-core-types"),
    ("vietmail-smime", "vietmail-mime-codec"),
    ("vietmail-openpgp", "vietmail-mime-codec"),
    // The shared composition root wires the Windows adapters into the engine.
    ("vietmail-host", "vietmail-platform-win"),
];

/// Highest layer whose crates must forbid `unsafe` (L5 `platform-win` holds the FFI).
pub const FORBID_UNSAFE_UP_TO: u8 = 4;

/// One workspace crate as the rules see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Krate {
    pub name: String,
    /// Workspace crates it depends on (any dependency kind).
    pub deps: Vec<String>,
    /// Whether its library root contains `#![forbid(unsafe_code)]` (`None`: no library).
    pub forbids_unsafe: Option<bool>,
}

pub fn class_of(name: &str) -> Option<Class> {
    TABLE.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Every violation, as a human-readable line (empty: the workspace is clean).
pub fn check(krates: &[Krate]) -> Vec<String> {
    let mut errors = Vec::new();
    for k in krates {
        let Some(class) = class_of(&k.name) else {
            errors.push(format!("{}: not in the layer table (xtask/src/layers.rs)", k.name));
            continue;
        };
        if let Class::Layer(layer) = class
            && layer <= FORBID_UNSAFE_UP_TO
            && k.forbids_unsafe == Some(false)
        {
            errors.push(format!("{} (L{layer}): lib.rs lacks #![forbid(unsafe_code)]", k.name));
        }
        for dep in &k.deps {
            let Some(dep_class) = class_of(dep) else {
                errors.push(format!("{} -> {dep}: dependency not in the layer table", k.name));
                continue;
            };
            match (class, dep_class) {
                (_, Class::Exempt) => {
                    errors.push(format!("{} -> {dep}: apps and tooling cannot be depended upon", k.name));
                }
                (Class::Exempt, _) => {}
                (Class::Layer(from), Class::Layer(to)) => {
                    let same_layer_ok = from == to && SAME_LAYER_EDGES.contains(&(k.name.as_str(), dep.as_str()));
                    if to > from || (to == from && !same_layer_ok) {
                        errors.push(format!(
                            "{} (L{from}) -> {dep} (L{to}): dependency must point to a lower layer",
                            k.name
                        ));
                    }
                }
            }
        }
    }
    errors
}

/// Builds the model from `cargo metadata --no-deps --format-version 1` output.
pub fn model_from_metadata(meta: &Value, read_lib: impl Fn(&str) -> Option<String>) -> Result<Vec<Krate>, String> {
    let packages = meta.get("packages").and_then(Value::as_array).ok_or("metadata has no packages")?;
    let names: Vec<&str> = packages.iter().filter_map(|p| p.get("name").and_then(Value::as_str)).collect();
    let mut out = Vec::new();
    for p in packages {
        let name = p.get("name").and_then(Value::as_str).ok_or("package without a name")?;
        let mut deps: Vec<String> = p
            .get("dependencies")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            // A crate naming itself (a dev-dependency enabling its own test feature) is no edge.
            .filter(|d| names.contains(d) && *d != name)
            .map(str::to_owned)
            .collect();
        deps.sort();
        deps.dedup();
        let lib_path = p
            .get("targets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|t| t.get("kind").and_then(Value::as_array).is_some_and(|k| k.iter().any(|k| k == "lib")))
            .and_then(|t| t.get("src_path").and_then(Value::as_str));
        let forbids_unsafe =
            lib_path.map(|path| read_lib(path).is_some_and(|src| src.contains("#![forbid(unsafe_code)]")));
        out.push(Krate { name: name.to_owned(), deps, forbids_unsafe });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(name: &str, deps: &[&str]) -> Krate {
        Krate { name: name.into(), deps: deps.iter().map(|d| (*d).to_owned()).collect(), forbids_unsafe: Some(true) }
    }

    #[test]
    fn downward_dependencies_pass() {
        let ws = [
            k("vietmail-core-types", &[]),
            k("vietmail-ports", &["vietmail-core-types"]),
            k("vietmail-storage", &["vietmail-core-types", "vietmail-ports"]),
            k("vietmail-engine", &["vietmail-storage", "vietmail-mime-codec"]),
            k("vietmail-cli", &["vietmail-engine", "vietmail-platform-win"]),
        ];
        assert_eq!(check(&ws), Vec::<String>::new());
    }

    #[test]
    fn upward_and_unlisted_same_layer_edges_fail() {
        let errs = check(&[
            k("vietmail-core-types", &["vietmail-storage"]),
            k("vietmail-net", &["vietmail-storage"]),
            k("vietmail-mime-codec", &["vietmail-smime"]),
        ]);
        assert_eq!(errs.len(), 3, "{errs:#?}");
        assert!(errs[0].contains("L0") && errs[0].contains("L3"));
    }

    #[test]
    fn whitelisted_same_layer_edges_pass_one_way_only() {
        assert!(check(&[k("vietmail-smime", &["vietmail-mime-codec"])]).is_empty());
        assert_eq!(check(&[k("vietmail-core-types", &["vietmail-ports"])]).len(), 1);
    }

    #[test]
    fn nobody_may_depend_on_apps_and_unknown_crates_are_reported() {
        let errs = check(&[k("vietmail-engine", &["vietmail-cli"]), k("vietmail-mystery", &[])]);
        assert_eq!(errs.len(), 2, "{errs:#?}");
    }

    #[test]
    fn core_crates_must_forbid_unsafe_but_platform_win_need_not() {
        let mut core = k("vietmail-engine", &[]);
        core.forbids_unsafe = Some(false);
        let mut win = k("vietmail-platform-win", &[]);
        win.forbids_unsafe = Some(false);
        let errs = check(&[core, win]);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("vietmail-engine"));
    }

    #[test]
    fn model_is_built_from_metadata() {
        let meta = serde_json::json!({"packages": [
            {"name": "vietmail-ports", "dependencies": [{"name": "vietmail-core-types"}, {"name": "serde"}, {"name": "vietmail-ports"}],
             "targets": [{"kind": ["lib"], "src_path": "ports/lib.rs"}]},
            {"name": "vietmail-core-types", "dependencies": [],
             "targets": [{"kind": ["lib"], "src_path": "core/lib.rs"}]},
            {"name": "xtask", "dependencies": [], "targets": [{"kind": ["bin"], "src_path": "main.rs"}]}
        ]});
        let model = model_from_metadata(&meta, |p| {
            Some(if p == "ports/lib.rs" { "#![forbid(unsafe_code)]".into() } else { String::new() })
        })
        .unwrap();
        assert_eq!(model[0].deps, vec!["vietmail-core-types"]);
        assert_eq!(model[0].forbids_unsafe, Some(true));
        assert_eq!(model[1].forbids_unsafe, Some(false));
        assert_eq!(model[2].forbids_unsafe, None);
    }
}
