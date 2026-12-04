//! Checks one layer on its own, before any merge: its keys, the type of each value and the
//! values with a fixed form. A higher layer that overrides a key must not hide a bad value
//! below it. Required keys and names are checked after the merge, because a layer is a
//! fragment and another layer may supply them.

use super::amount::{self, Unit};
use super::duration;
use super::values::{command_fault, file_command_fault, file_matcher, owns_fault};
use crate::de::{Sink, Sourced, check_fields, read, unknown_key};
use crate::keys::global::{Builds, CacheRetention, GLOBAL_KEYS, Pregate, Reserve};
use crate::keys::project::{
    CacheSection, Defaults, ExternalDef, GateCoverageExemption, GroupDef, PROJECT_KEYS,
    ProjectSection, RuleDef, SelectionSection, ShareSection, StepDef, TargetDef,
};
use crate::tree::{Node, Value, join_index, join_key};
use fastgate_diag::{Diagnostic, codes};
use serde::de::DeserializeOwned;

mod paths;

/// Every fault in one project-shaped layer: a project file, an include, the extra JSON, the
/// variables or the flags.
pub fn project_layer(tree: &Node) -> Vec<Diagnostic> {
    let sink = Sink::default();
    let mut faults = Vec::new();
    let Some(top) = tree.table() else {
        return vec![];
    };
    known_keys(tree, PROJECT_KEYS, &sink);
    for (name, entry) in &top.entries {
        let node = &entry.node;
        match name.as_str() {
            "project" => check_fields::<ProjectSection>(node, name, &sink),
            "defaults" => defaults(node, &sink, &mut faults),
            "selection" => check_fields::<SelectionSection>(node, name, &sink),
            "gate-check" => {
                if let Some(argv) = read::<Sourced<Vec<String>>>(node, name, &sink) {
                    faults.extend(command_fault(&argv));
                }
            }
            "gate-coverage-exempt" => {
                if let Some(exemptions) =
                    read::<Vec<Sourced<GateCoverageExemption>>>(node, name, &sink)
                {
                    faults.extend(exemptions.iter().filter_map(|entry| {
                        entry.value.matcher().err().map(|why| {
                            entry.diagnostic(&fastgate_diag::codes::config::BAD_VALUE, why)
                        })
                    }));
                }
            }
            "audit" => check_fields::<crate::keys::audit::Audit>(node, name, &sink),
            "cache" => {
                check_fields::<CacheSection>(node, name, &sink);
                session_environment(node, &mut faults);
            }
            "log" => check_fields::<crate::keys::project::LogSection>(node, name, &sink),
            "external" => each_entry::<ExternalDef>(node, name, &sink),
            "share" => {
                check_fields::<ShareSection>(node, name, &sink);
                let forms = [("cpu", Unit::Threads), ("memory", Unit::Memory)];
                amounts(node, name, &forms, &mut faults);
            }
            "rule" => each_element::<RuleDef>(node, name, &sink),
            "group" => each_entry::<GroupDef>(node, name, &sink),
            "target" => {
                each_entry::<TargetDef>(node, name, &sink);
                target_values(node, name, &mut faults);
            }
            "database" => {
                each_entry::<crate::keys::database::DatabaseDef>(node, name, &sink);
                faults.extend(super::database::layer_faults(node, name));
            }
            "step" => each_entry::<StepDef>(node, name, &sink),
            _ => {}
        }
    }
    paths::check(tree, &mut faults);
    let mut all = sink.into_diagnostics();
    all.append(&mut faults);
    all
}

fn session_environment(node: &Node, faults: &mut Vec<Diagnostic>) {
    let Some(Node {
        value: Value::Array(names),
        ..
    }) = node.at(&["strip-session-env"])
    else {
        return;
    };
    for (index, name) in names.iter().enumerate() {
        if let Value::String(value) = &name.value
            && !crate::session_environment::can_strip(value)
        {
            let key = join_index("cache.strip-session-env", name.local_index.unwrap_or(index));
            let why = if crate::session_environment::is_name(value) {
                "this name is reserved for tool lookup, the runtime, Git or fastgate itself"
            } else {
                "use one exact shell environment name per entry"
            };
            faults.push(name.source.place(
                Diagnostic::error(&fastgate_diag::codes::config::BAD_VALUE, why),
                &key,
            ));
        }
    }
}

/// Every fault in the global config.
pub fn global_layer(tree: &Node) -> Vec<Diagnostic> {
    let sink = Sink::default();
    let mut faults = Vec::new();
    known_keys(tree, GLOBAL_KEYS, &sink);
    if let Some(node) = tree.at(&["defaults"]) {
        defaults(node, &sink, &mut faults);
    }
    if let Some(node) = tree.at(&["db"]) {
        check_fields::<crate::keys::database::DbSection>(node, "db", &sink);
        faults.extend(super::database::db_section_faults(node));
    }
    if let Some(node) = tree.at(&["reserve"]) {
        reserve(node, &sink, &mut faults);
    }
    if let Some(node) = tree.at(&["log"]) {
        check_fields::<crate::keys::project::LogSection>(node, "log", &sink);
    }
    if let Some(node) = tree.at(&["cache"]) {
        check_fields::<CacheRetention>(node, "cache", &sink);
    }
    if let Some(node) = tree.at(&["pregate"]) {
        pregate(node, &sink, &mut faults);
    }
    if let Some(node) = tree.at(&["builds"]) {
        check_fields::<Builds>(node, "builds", &sink);
        amounts(node, "builds", &[("ram-budget", Unit::Memory)], &mut faults);
    }
    let mut all = sink.into_diagnostics();
    all.append(&mut faults);
    all
}

fn pregate(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<Pregate>(node, "pregate", sink);
    let Some(Node {
        value: Value::Array(checkouts),
        ..
    }) = node.at(&["checkouts"])
    else {
        return;
    };
    for (index, path) in checkouts.iter().enumerate() {
        if let Value::String(value) = &path.value
            && (!std::path::Path::new(value).is_absolute() || value.contains('\0'))
        {
            let key = join_index("pregate.checkouts", path.local_index.unwrap_or(index));
            faults.push(path.source.place(
                Diagnostic::error(&codes::config::BAD_VALUE, "use an absolute checkout path"),
                &key,
            ));
        }
    }
}

/// `[reserve]`: its keys, then the form of each value.
fn reserve(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<Reserve>(node, "reserve", sink);
    let forms = [
        ("cpu", Unit::Threads),
        ("memory", Unit::Memory),
        ("memory-floor", Unit::Memory),
        ("disk-floor", Unit::Memory),
        ("edit-lane", Unit::Percent),
    ];
    amounts(node, "reserve", &forms, faults);
    if let Some(value) = node.at(&["starve-after"])
        && let Value::String(text) = &value.value
    {
        let key = join_key("reserve", "starve-after");
        faults.extend(duration::fault(text, &value.source, &key));
    }
}

/// The form of each amount in a section. A value of the wrong type was reported already.
fn amounts(node: &Node, section: &str, forms: &[(&str, Unit)], faults: &mut Vec<Diagnostic>) {
    for (name, unit) in forms {
        if let Some(value) = node.at(&[name])
            && let Value::String(text) = &value.value
        {
            let key = join_key(section, name);
            faults.extend(amount::fault(text, *unit, &value.source, &key));
        }
    }
}

fn known_keys(tree: &Node, allowed: &[&str], sink: &Sink) {
    for (name, entry) in tree.table().map(|t| &t.entries).into_iter().flatten() {
        if !allowed.contains(&name.as_str()) {
            unknown_key(sink, &entry.key_source, join_key("", name), allowed);
        }
    }
}

fn defaults(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<Defaults>(node, "defaults", sink);
    if let Some(budget) = node.at(&["budget"])
        && let Value::String(text) = &budget.value
        && let Some(d) = duration::fault(text, &budget.source, "defaults.budget")
    {
        faults.push(d);
    }
}

/// The values of each target that are wrong whatever another layer sets. Their types were
/// checked already, so a value of the wrong type is skipped here.
fn target_values(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) {
    for (name, entry) in node.table().map(|t| &t.entries).into_iter().flatten() {
        let at = join_key(key, name);
        let quiet = Sink::default();
        if let Some(n) = entry.node.at(&["command"])
            && let Some(argv) = read::<Sourced<Vec<String>>>(n, &join_key(&at, "command"), &quiet)
        {
            faults.extend(command_fault(&argv));
        }
        if let Some(per_file) = entry.node.at(&["per-file"]) {
            per_file_values(per_file, &join_key(&at, "per-file"), faults);
        }
        if let Some(n) = entry.node.at(&["budget"])
            && let Value::String(text) = &n.value
            && let Some(d) = duration::fault(text, &n.source, &join_key(&at, "budget"))
        {
            faults.push(d);
        }
        if let Some(n) = entry.node.at(&["owns"])
            && let Some(owns) = read::<Sourced<Vec<String>>>(n, &join_key(&at, "owns"), &quiet)
        {
            faults.extend(owns_fault(&owns));
        }
    }
}

fn per_file_values(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) {
    let quiet = Sink::default();
    if let Some(command) = node.at(&["command"])
        && let Some(argv) = read::<Sourced<Vec<String>>>(command, &join_key(key, "command"), &quiet)
    {
        faults.extend(file_command_fault(&argv));
    }
    if let Some(files) = node.at(&["files"])
        && let Some(globs) = read::<Sourced<Vec<String>>>(files, &join_key(key, "files"), &quiet)
        && let Err(why) = file_matcher(&globs.value)
    {
        faults.push(globs.diagnostic(&codes::config::BAD_VALUE, why));
    }
}

fn each_element<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) {
    match &node.value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let at = join_index(key, item.local_index.unwrap_or(i));
                check_fields::<T>(item, &at, sink);
            }
        }
        _ => {
            let _ = read::<Vec<T>>(node, key, sink);
        }
    }
}

fn each_entry<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) {
    match &node.value {
        Value::Table(t) => {
            for (name, entry) in &t.entries {
                check_fields::<T>(&entry.node, &join_key(key, name), sink);
            }
        }
        _ => {
            let _ = read::<std::collections::BTreeMap<String, T>>(node, key, sink);
        }
    }
}
