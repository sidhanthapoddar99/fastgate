//! Validate complete service definitions and the names a test will actually receive.

use super::{names, values};
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::{ResourceCommand, ResourceDef};
use fastgate_diag::{Diagnostic, codes::config as code};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn check(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    let mut seen = BTreeMap::new();
    for (name, def) in &file.resource {
        names::check_name(name, def, "resource", faults);
        if let Some(first) = seen.insert(name.to_ascii_lowercase(), &def.source) {
            faults.push(def.diagnostic(
                &code::BAD_NAME,
                format!(
                    "resource names differ only by case at {first} and {}",
                    def.source
                ),
            ));
        }
        recipe(&def.value, faults);
    }
}

/// Validate an inherited list once on its boundary.
pub(super) fn target(file: &ProjectFile, target: &TargetDef, faults: &mut Vec<Diagnostic>) {
    let Some(list) = target.resources.as_deref().filter(|v| !v.is_empty()) else {
        return;
    };
    let inherited = target
        .boundary
        .as_ref()
        .and_then(|name| file.boundary.get(&name.value))
        .and_then(|boundary| boundary.value.resources.as_ref())
        .and_then(|defaults| defaults.first());
    if inherited.is_none_or(|first| first.source != list[0].source) {
        references(file, list, faults);
    }
}

pub(super) fn references(
    file: &ProjectFile,
    list: &[Sourced<String>],
    faults: &mut Vec<Diagnostic>,
) {
    let mut seen = BTreeSet::new();
    for binding in list {
        let name = &binding.value;
        if !file.resource.contains_key(name) {
            faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                format!("unknown resource `{name}`, define it in .fastgate/resources/{name}.yaml"),
            ));
        } else if !seen.insert(name) {
            faults
                .push(binding.diagnostic(&code::BAD_VALUE, format!("duplicate resource `{name}`")));
        }
    }
}

fn recipe(def: &ResourceDef, faults: &mut Vec<Diagnostic>) {
    for input in &def.inputs {
        if let Err(why) = crate::select::matcher::project_glob(&input.value) {
            faults.push(input.diagnostic(&code::BAD_VALUE, why));
        }
    }
    if def.start.value.is_empty() {
        faults.push(
            def.start
                .diagnostic(&code::BAD_VALUE, "give a start command"),
        );
    }
    if let Some(cmd) = &def.identity {
        command(cmd, None, false, faults);
    }
    let bound = Some(def.identity.is_some());
    for (index, cmd) in def.start.value.iter().enumerate() {
        let last = index + 1 == def.start.value.len();
        command(cmd, bound, last, faults);
        if let Some(bg) = &cmd.background
            && bg.value
            && def.ready.is_empty()
        {
            faults.push(bg.diagnostic(
                &code::BAD_VALUE,
                "a background server needs a ready command",
            ));
        }
    }
    for cmd in def.ready.iter().chain(&def.stop) {
        command(cmd, bound, false, faults);
    }
}

/// None for identity itself. A copy can expand its identity only if one was requested.
fn command(
    cmd: &ResourceCommand,
    identity: Option<bool>,
    last_start: bool,
    faults: &mut Vec<Diagnostic>,
) {
    faults.extend(values::command_fault(&cmd.run));
    if let Some(bg) = &cmd.background
        && !last_start
    {
        faults.push(bg.diagnostic(
            &code::BAD_VALUE,
            "background belongs only on the last start command",
        ));
    }
    let argv = &cmd.run.value;
    if argv
        .first()
        .is_some_and(|tool| tool.contains(['{', '}', '\0']))
    {
        faults.push(
            cmd.run
                .diagnostic(&code::BAD_VALUE, "use a literal program name"),
        );
    }
    let valid = |text: &str| !text.contains('\0') && valid_template(text, identity);
    for (key, value) in &cmd.env {
        let name = key.to_ascii_uppercase();
        if key.is_empty()
            || key.contains(['=', '\0'])
            || name.starts_with("FG_")
            || name.starts_with("FASTGATE_")
        {
            faults.push(value.diagnostic(&code::BAD_VALUE, "invalid or reserved command variable"));
        }
        if !valid(&value.value) {
            faults.push(value.diagnostic(
                &code::BAD_VALUE,
                "invalid resource placeholder in command environment",
            ));
        }
    }
    if argv.iter().skip(1).any(|arg| !valid(arg)) {
        faults.push(cmd.run.diagnostic(
            &code::BAD_VALUE,
            "invalid resource placeholder in command arguments",
        ));
    }
}

fn valid_template(mut text: &str, identity: Option<bool>) -> bool {
    while let Some(pos) = text.find(['{', '}']) {
        text = &text[pos..];
        if let Some(rest) = text.strip_prefix("{{").or_else(|| text.strip_prefix("}}")) {
            text = rest;
            continue;
        }
        if identity.is_none() || !text.starts_with('{') {
            return false;
        }
        let Some((token, rest)) = text[1..].split_once('}') else {
            return false;
        };
        if !(matches!(token, "id" | "dir" | "output" | "port")
            || (identity == Some(true) && token == "identity"))
        {
            return false;
        }
        text = rest;
    }
    true
}

pub(in crate::config) fn unused(file: &ProjectFile) -> Vec<Diagnostic> {
    if file.resource.is_empty() {
        return Vec::new();
    }
    let used: BTreeSet<_> = file
        .target
        .values()
        .filter_map(|target| target.value.resources.as_ref())
        .flatten()
        .map(|name| &name.value)
        .collect();
    file.resource
        .iter()
        .filter(|(name, _)| !used.contains(name))
        .map(|(name, def)| {
            def.source.place(
                Diagnostic::warning(
                    &code::UNUSED_RESOURCE,
                    format!("no test target uses resource `{name}`"),
                ),
                &def.key,
            )
        })
        .collect()
}
