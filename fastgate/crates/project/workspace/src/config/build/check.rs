//! Checks one layer on its own, before any merge: its keys, the type of each value and the
//! values with a fixed form. A higher layer that overrides a key must not hide a bad value
//! below it. Required keys and names are checked after the merge, because a layer is a
//! fragment and another layer may supply them.

use super::amount;
use super::duration;
use super::values::{command_fault, file_command_fault, file_matcher};
use crate::config::de::{Sink, Sourced, check_fields, read, unknown_key};
use crate::config::keys::beta::BetaSection;
use crate::config::keys::boundaries::BoundariesSection;
use crate::config::keys::global::{
    GLOBAL_KEYS, GlobalCacheSection, GlobalGeneralSection, GlobalRustCheckSection,
    GlobalRustSection, RamSection, Reserve, RetentionSection,
};
use crate::config::keys::project::{
    BoundaryDef, CacheSection, CategorySection, ExternalDef, GeneralSection, GoSection, GroupDef,
    LanguageTestSection, PROJECT_KEYS, PythonMypySection, PythonSection, PythonTypecheckSection,
    RuleDef, RustClippySection, RustFormatSection, RustSection, RustTestSection, SelectionSection,
    StepDef, TargetDef, TestSection, TypeScriptSection, TypeScriptTypecheckSection, Warnings,
};
use crate::config::keys::skip::SkipDef;
use crate::config::keys::test_profile::{PackageProfile, ProfileSection};
use crate::config::tree::{Node, Value, join_index, join_key};
use fastgate_base::amount::Unit;
use fastgate_diag::{Diagnostic, codes};
use serde::de::DeserializeOwned;

mod forbidden;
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
            "general" => general(node, &sink, &mut faults),
            "test" => test_section(node, &sink, &mut faults),
            "selection" => check_fields::<SelectionSection>(node, name, &sink),
            "gate" => check_fields::<crate::config::keys::gate::GateSection>(node, name, &sink),
            "merge" => check_fields::<crate::config::keys::merge::MergeSection>(node, name, &sink),
            "vulnerabilities" => vulnerabilities(node, name, &sink),
            "cache" => {
                check_fields::<CacheSection>(node, name, &sink);
                session_environment(node, &mut faults);
            }
            "retention" => {
                check_fields::<crate::config::keys::project::ProjectRetention>(node, name, &sink)
            }
            "log" => check_fields::<crate::config::keys::project::LogSection>(node, name, &sink),
            "beta" => check_fields::<BetaSection>(node, name, &sink),
            "external" => each_entry::<ExternalDef>(node, name, &sink),
            "rust" => rust_section(node, false, &sink, &mut faults),
            "rule" => each_element::<RuleDef>(node, name, &sink),
            "skip" => each_element::<SkipDef>(node, name, &sink),
            "group" => each_entry::<GroupDef>(node, name, &sink),
            "warnings" => check_fields::<Warnings>(node, name, &sink),
            "ignore" | "include" => {
                let _ = read::<Vec<String>>(node, name, &sink);
            }
            "boundaries" => boundaries_section(node, &sink, &mut faults),
            "boundary" => {
                each_entry::<BoundaryDef>(node, name, &sink);
                target_values(node, name, &mut faults);
            }
            "target" => {
                each_entry::<TargetDef>(node, name, &sink);
                target_values(node, name, &mut faults);
            }
            "database" => {
                each_entry::<crate::config::keys::database::DatabaseDef>(node, name, &sink);
                faults.extend(super::database::layer_faults(node, name));
            }
            "step" => each_entry::<StepDef>(node, name, &sink),
            "recipe" => each_entry::<crate::config::keys::recipe::BlockDef>(node, name, &sink),
            _ => tool_section(name, node, &sink, &mut faults),
        }
    }
    paths::check(tree, &mut faults);
    let mut all = sink.into_diagnostics();
    all.append(&mut faults);
    all
}

/// `[boundaries]` holds the settings every boundary inherits. A `paths` there would claim files
/// for no boundary, so it is refused with where paths go, not as an unknown key.
fn boundaries_section(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    const KEY: &str = "boundaries";
    if let Some(entry) = node.table().and_then(|table| table.entries.get("paths")) {
        let why = format!(
            "`[boundaries]` holds the settings every boundary inherits and takes no `paths`; \
             put the paths in a boundary's own file, `{}/<name>.toml` (see {})",
            crate::config::load::boundary_file::FOLDER,
            codes::SKILL_PAGE
        );
        let diag = Diagnostic::error(&codes::config::BOUNDARY_BAD, why);
        faults.push(entry.key_source.place(diag, &join_key(KEY, "paths")));
    }
    check_fields_except::<BoundariesSection>(node, KEY, &["paths"], sink);
}

fn session_environment(node: &Node, faults: &mut Vec<Diagnostic>) {
    use crate::config::session_environment::{can_pass, can_strip, is_name};
    type Allowed = fn(&str) -> bool;
    let lists: [(&str, Allowed, &str); 2] = [
        (
            "strip-session-env",
            can_strip,
            "this name is reserved for tool lookup, the runtime, Git or fastgate itself",
        ),
        (
            "pass-env",
            can_pass,
            "this name cannot be listed in `cache.pass-env` because the shell, systemd or fastgate sets or omits it per start, so the pass key does not hold it",
        ),
    ];
    for (list, allowed, reserved) in lists {
        let Some(Value::Array(names)) = node.at(&[list]).map(|node| &node.value) else {
            continue;
        };
        for (index, name) in names.iter().enumerate() {
            if let Value::String(value) = &name.value
                && !allowed(value)
            {
                let index = name.local_index.unwrap_or(index);
                let why = if is_name(value) {
                    reserved
                } else {
                    "use one exact shell environment name per entry"
                };
                faults.push(name.source.place(
                    Diagnostic::error(&codes::config::BAD_VALUE, why),
                    &join_index(&join_key("cache", list), index),
                ));
            }
        }
    }
}

/// Every fault in the global config.
pub fn global_layer(tree: &Node) -> Vec<Diagnostic> {
    let sink = Sink::default();
    let mut faults = Vec::new();
    known_keys(tree, GLOBAL_KEYS, &sink);
    check_table::<GlobalGeneralSection>(tree, "general", &sink);
    if let Some(node) = tree.at(&["test"]) {
        test_section(node, &sink, &mut faults);
    }
    if let Some(node) = tree.at(&["rust"]) {
        rust_section(node, true, &sink, &mut faults);
    }
    for name in ["lint", "format", "typecheck", "typescript", "python", "go"] {
        if let Some(node) = tree.at(&[name]) {
            tool_section(name, node, &sink, &mut faults);
        }
    }
    if let Some(node) = tree.at(&["cache"]) {
        check_fields::<GlobalCacheSection>(node, "cache", &sink);
        session_environment(node, &mut faults);
    }
    check_table::<crate::config::keys::project::LogSection>(tree, "log", &sink);
    if let Some(node) = tree.at(&["ram"]) {
        check_fields::<RamSection>(node, "ram", &sink);
        amounts(node, "ram", &[("budget", Unit::Memory)], &mut faults);
    }
    if let Some(node) = tree.at(&["reserve"]) {
        reserve(node, &sink, &mut faults);
    }
    check_table::<RetentionSection>(tree, "retention", &sink);
    if let Some(node) = tree.at(&["retention"]) {
        retention(node, &mut faults);
    }
    if let Some(node) = tree.at(&["vulnerabilities"]) {
        use crate::config::keys::vulnerabilities::{GlobalVulnerabilitiesSection, REFRESH_DAYS};
        check_fields::<GlobalVulnerabilitiesSection>(node, "vulnerabilities", &sink);
        ranges(
            node,
            "vulnerabilities",
            &[("refresh-days", REFRESH_DAYS)],
            &mut faults,
        );
    }
    if let Some(node) = tree.at(&["resources"]) {
        use crate::config::keys::resource::{Limits, memory};
        check_fields::<Limits>(node, "resources", &sink);
        if let Some(value) = node.at(&["container-memory"])
            && let Some(size) = read::<Sourced<String>>(value, "resources.container-memory", &sink)
            && memory(&size.value).is_none()
        {
            faults.push(size.diagnostic(
                &codes::config::BAD_VALUE,
                "use a positive size such as 1GiB for container-memory",
            ));
        }
    }
    if let Some(node) = tree.at(&["db"]) {
        check_fields::<crate::config::keys::database::DbSection>(node, "db", &sink);
        faults.extend(super::database::db_section_faults(node));
    }
    let mut all = sink.into_diagnostics();
    all.append(&mut faults);
    all
}

/// `[reserve]`: its keys, then the form of each value.
fn reserve(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<Reserve>(node, "reserve", sink);
    let forms = [
        ("cpu", Unit::Threads),
        ("memory", Unit::Memory),
        ("memory-floor", Unit::Memory),
        ("disk-floor", Unit::Memory),
    ];
    amounts(node, "reserve", &forms, faults);
    check_duration(node, "reserve", "starve-after", faults);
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

/// `[retention]`: the days, the old Rust builds cleanup's numbers and the listed runs are in their
/// ranges.
fn retention(node: &Node, faults: &mut Vec<Diagnostic>) {
    use crate::config::keys::global::{
        CACHE_DAYS, HISTORY_DAYS, LISTED_RUNS, OLD_BUILDS_AFTER_DAYS, OLD_BUILDS_KEEP,
    };
    let each = [
        ("history-days", HISTORY_DAYS),
        ("old-builds-after-days", OLD_BUILDS_AFTER_DAYS),
        ("old-builds-keep", OLD_BUILDS_KEEP),
        ("listed-runs", LISTED_RUNS),
    ];
    ranges(node, "retention", &each, faults);
    let mut too_long = Vec::new();
    ranges(
        node,
        "retention",
        &[("cache-days", CACHE_DAYS)],
        &mut too_long,
    );
    let why = "a stored pass answers for 30 days at most, and the failure that ended it is forgotten \
               a day later, so one that is kept for longer could answer again";
    faults.extend(too_long.into_iter().map(|fault| fault.note(why)));
}

/// Each number of a section is in its range. A value of the wrong type was reported already.
fn ranges(
    node: &Node,
    section: &str,
    each: &[(&str, std::ops::RangeInclusive<u32>)],
    faults: &mut Vec<Diagnostic>,
) {
    for (name, range) in each {
        if let Some(value) = node.at(&[name])
            && let Value::Integer(n) = value.value
            && !u32::try_from(n).is_ok_and(|n| range.contains(&n))
        {
            let (low, high) = (range.start(), range.end());
            faults.push(value.source.place(
                Diagnostic::error(
                    &codes::config::BAD_VALUE,
                    format!("{n} is out of range; use {low} to {high}"),
                ),
                &join_key(section, name),
            ));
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

fn general(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<GeneralSection>(node, "general", sink);
    if let Some(ver) = node.at(&["min-version"])
        && let Value::String(text) = &ver.value
        && fastgate_base::version::parse_semver(text).is_none()
    {
        faults.push(ver.source.place(
            Diagnostic::error(
                &codes::config::BAD_VALUE,
                format!("`{text}` is not a valid version; use MAJOR.MINOR.PATCH, such as `0.2.0`"),
            ),
            "general.min-version",
        ));
    }
}

fn test_section(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    check_fields::<TestSection>(node, "test", sink);
    check_duration(node, "test", "budget", faults);
}

fn rust_section(node: &Node, is_global: bool, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    let cleaned = forbidden::strip(node, "rust", forbidden::rust_reason, faults);
    if is_global {
        check_fields_except::<GlobalRustSection>(
            &cleaned,
            "rust",
            &["test", "lint", "typecheck"],
            sink,
        );
    } else {
        check_fields_except::<RustSection>(
            &cleaned,
            "rust",
            &["test", "lint", "typecheck", "format"],
            sink,
        );
    }
    if let Some(test) = cleaned.at(&["test"]) {
        check_fields_except::<RustTestSection>(test, "rust.test", &["profile"], sink);
        check_duration(test, "rust.test", "budget", faults);
        if let Some(profile) = test.at(&["profile"]) {
            rust_profile_section(profile, sink);
        }
    }
    rust_check_subtables(&cleaned, is_global, sink);
}

fn rust_check_subtables(cleaned: &Node, is_global: bool, sink: &Sink) {
    for key in ["rust.lint", "rust.typecheck"] {
        if is_global {
            check_table::<GlobalRustCheckSection>(cleaned, key, sink);
        } else {
            check_table::<RustClippySection>(cleaned, key, sink);
        }
    }
    if !is_global {
        check_table::<RustFormatSection>(cleaned, "rust.format", sink);
    }
}

fn rust_profile_section(profile: &Node, sink: &Sink) {
    check_fields_except::<ProfileSection>(
        profile,
        "rust.test.profile",
        &["dependencies", "package"],
        sink,
    );
    check_table::<PackageProfile>(profile, "rust.test.profile.dependencies", sink);
    if let Some(packages) = profile.at(&["package"]) {
        each_entry::<PackageProfile>(packages, "rust.test.profile.package", sink);
    }
}

/// The table of one category, such as `[lint]`, and the tables of one language, in the project's
/// layers and the global file alike.
fn tool_section(name: &str, node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    match name {
        "lint" | "format" | "typecheck" => check_fields::<CategorySection>(node, name, sink),
        "typescript" => typescript_section(node, sink, faults),
        "python" => python_section(node, sink, faults),
        "go" => go_section(node, sink, faults),
        _ => {}
    }
}

fn typescript_section(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    let node = &forbidden::strip(node, "typescript", forbidden::typescript_reason, faults);
    let tables = &["lint", "format", "typecheck", "test"];
    check_fields_except::<TypeScriptSection>(node, "typescript", tables, sink);
    check_table::<CategorySection>(node, "typescript.lint", sink);
    check_table::<CategorySection>(node, "typescript.format", sink);
    check_table::<TypeScriptTypecheckSection>(node, "typescript.typecheck", sink);
    language_test_section(node, "typescript.test", sink, faults);
}

fn python_section(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    let node = &forbidden::strip(node, "python", forbidden::python_reason, faults);
    let tables = &["lint", "typecheck", "test"];
    check_fields_except::<PythonSection>(node, "python", tables, sink);
    check_table::<CategorySection>(node, "python.lint", sink);
    language_test_section(node, "python.test", sink, faults);
    if let Some(typecheck) = node.at(&["typecheck"]) {
        let key = "python.typecheck";
        check_fields_except::<PythonTypecheckSection>(typecheck, key, &["mypy"], sink);
        check_table::<PythonMypySection>(typecheck, "python.typecheck.mypy", sink);
    }
}

/// Checks the table that the last word of `key` names in `node`, when it is there.
fn check_table<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) {
    let name = key.rsplit('.').next().unwrap_or(key);
    if let Some(table) = node.at(&[name]) {
        check_fields::<T>(table, key, sink);
    }
}

fn go_section(node: &Node, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    let node = &forbidden::strip(node, "go", forbidden::go_reason, faults);
    check_fields_except::<GoSection>(node, "go", &["test"], sink);
    language_test_section(node, "go.test", sink, faults);
}

/// The `test` table of one language's table `node`.
fn language_test_section(node: &Node, key: &str, sink: &Sink, faults: &mut Vec<Diagnostic>) {
    if let Some(test) = node.at(&["test"]) {
        check_fields::<LanguageTestSection>(test, key, sink);
        check_duration(test, key, "budget", faults);
    }
}

/// Checks each field of `node` as `T`, skipping nested sub-tables that are checked on their own
/// so a fault in one field never hides another fault in the same sub-table.
fn check_fields_except<T: DeserializeOwned>(node: &Node, key: &str, skip: &[&str], sink: &Sink) {
    let Some(table) = node.table() else {
        check_fields::<T>(node, key, sink);
        return;
    };
    let mut filtered = crate::config::tree::Table::default();
    for (name, entry) in &table.entries {
        if !skip.contains(&name.as_str()) {
            filtered.entries.insert(name.clone(), entry.clone());
        }
    }
    let part = Node {
        value: Value::Table(filtered),
        ..node.clone_shallow()
    };
    check_fields::<T>(&part, key, sink);
}

/// The form of the duration `name` in the table at `key`. A value of the wrong type was reported
/// already.
fn check_duration(node: &Node, key: &str, name: &str, faults: &mut Vec<Diagnostic>) {
    if let Some(value) = node.at(&[name])
        && let Value::String(text) = &value.value
    {
        faults.extend(duration::fault(text, &value.source, &join_key(key, name)));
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
        check_duration(&entry.node, &at, "budget", faults);
        check_duration(&entry.node, &at, "timeout", faults);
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

/// Each accepted finding is checked on its own, so one with a fault hides no other.
fn vulnerabilities(node: &Node, key: &str, sink: &Sink) {
    use crate::config::keys::vulnerabilities::{AcceptDef, VulnerabilitiesSection};
    check_fields_except::<VulnerabilitiesSection>(node, key, &["accept"], sink);
    if let Some(accept) = node.at(&["accept"]) {
        each_element::<AcceptDef>(accept, &join_key(key, "accept"), sink);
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
