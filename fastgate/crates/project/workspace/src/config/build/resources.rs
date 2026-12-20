//! Validate complete service definitions and the names a test will actually receive.

use super::{duration, names, runs, values};
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::ResourceDef;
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
        container(&def.value, faults);
    }
}

/// Validate an inherited list once on its boundary. Collisions depend on each leaf's environment.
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
    collisions(file, target, list, faults);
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
                format!("unknown resource `{name}`, define it in .fastgate/resources/{name}.toml"),
            ));
        } else if !seen.insert(name) {
            faults
                .push(binding.diagnostic(&code::BAD_VALUE, format!("duplicate resource `{name}`")));
        }
    }
}

fn collisions(
    file: &ProjectFile,
    target: &TargetDef,
    list: &[Sourced<String>],
    faults: &mut Vec<Diagnostic>,
) {
    let mut used = BTreeMap::new();
    for (key, var) in &target.env {
        used.insert(key.to_ascii_uppercase(), &var.source);
    }
    if let Some(worker) = &target.worker_urls_env {
        used.insert(worker.value.to_ascii_uppercase(), &worker.source);
    }
    if let Some(db) = target
        .database
        .as_ref()
        .and_then(|name| file.database.get(&name.value))
    {
        for key in db.value.env.keys() {
            used.insert(key.to_ascii_uppercase(), &db.source);
        }
    }
    for binding in list {
        let Some(def) = file.resource.get(&binding.value) else {
            continue;
        };
        for (key, var) in &def.value.env {
            if let Some(first) = used.insert(key.to_ascii_uppercase(), &var.source) {
                faults.push(var.diagnostic(
                    &code::BAD_VALUE,
                    format!(
                        "`{key}` is already bound at {first} for `{}` at {}",
                        binding.key, binding.source
                    ),
                ));
            }
        }
    }
}

fn container(def: &ResourceDef, faults: &mut Vec<Diagnostic>) {
    if !runs::names_an_image(&def.image.value) {
        faults.push(
            def.image
                .diagnostic(&code::BAD_VALUE, "expected a prebuilt container image name"),
        );
    }
    if def.port.value == 0 {
        faults.push(
            def.port
                .diagnostic(&code::BAD_VALUE, "expected a TCP port from 1 to 65535"),
        );
    }
    readiness(def, faults);
    if let Some(argv) = &def.command {
        faults.extend(values::command_fault(argv));
    }
    variables(def, faults);
}

fn readiness(def: &ResourceDef, faults: &mut Vec<Diagnostic>) {
    let probe = &def.health.value;
    let valid = match (probe.tcp, &probe.http) {
        (Some(true), None) => true,
        (None, Some(path)) => {
            path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains(['#', '\\'])
                && path.bytes().all(|b| b.is_ascii_graphic())
        }
        _ => false,
    };
    if !valid {
        faults.push(def.health.diagnostic(
            &code::BAD_VALUE,
            "choose exactly one probe, tcp = true or http = \"/ready\"",
        ));
    }
    if let Some(timeout) = &probe.timeout {
        faults.extend(duration::fault(
            &timeout.value,
            &timeout.source,
            &timeout.key,
        ));
    }
}

fn variables(def: &ResourceDef, faults: &mut Vec<Diagnostic>) {
    for (name, var) in &def.container_env {
        if name.is_empty() || name.contains('=') {
            faults.push(var.diagnostic(
                &code::BAD_VALUE,
                "expected a container variable name without '='",
            ));
        }
    }
    for (name, var) in &def.env {
        if !fastgate_base::env::worker_urls_name(name) {
            faults.push(var.diagnostic(
                &code::BAD_VALUE,
                "use a project variable, outside reserved runtime names",
            ));
        }
        if !valid_template(&var.value) {
            faults.push(var.diagnostic(
                &code::BAD_VALUE,
                "only {host}, {port} and {endpoint} may appear in a container binding",
            ));
        }
    }
}

fn valid_template(mut text: &str) -> bool {
    while let Some(pos) = text.find(['{', '}']) {
        let Some(rest) = ["{host}", "{port}", "{endpoint}"]
            .into_iter()
            .find_map(|word| text[pos..].strip_prefix(word))
        else {
            return false;
        };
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
