//! What holds for the whole project: `fastgate.yaml` and the parts of the language files that are
//! no setting of one check.

use super::Model;
use super::out::{Out, place};
use crate::config::form::keys::project::Checks;
use crate::config::form::keys::skip::Skip;
use crate::config::form::keys::words::Texts;
use crate::config::form::typed::Form;
use crate::config::keys::target::Runner;
use crate::config::tree::{Entry, Node, Value};
use serde::Serialize;

/// What holds for the whole project, each part at its place in the model.
pub(crate) fn lower(model: &mut Model<'_>, merged: &Node) {
    let (form, out) = (model.form, &mut model.out);
    let project = &form.project.value;
    out.set(&["general", "min-version"], project.min_version.as_ref());
    out.set(&["general", "id"], project.id.as_ref());
    checks(out, &project.checks);
    out.list(&["cache", "pass-env"], &project.checks.variables.keep);
    for warning in &project.quiet {
        out.word(&["warnings", &word(warning.value)], &place(warning), false);
    }
    // The model has the same sections, so their values keep the places that they have.
    for section in ["gate", "merge", "vulnerabilities", "secrets"] {
        whole(out, merged, &[section], &[section]);
    }
    languages(out, form, merged);
    skips(out, form);
    strict(model);
}

/// A warning that makes the gate red is one of the gate's own rules.
fn strict(model: &mut Model<'_>) {
    let project = &model.form.project.value;
    let quiet: Vec<String> = project.quiet.iter().map(|at| word(at.value)).collect();
    for at in &project.strict {
        let name = word(at.value);
        if quiet.contains(&name) {
            let why = format!("`{name}` stands in `quiet` too; keep it in one of the two");
            model.fault(at, why);
        }
        model.out.word(&["gate", &name], &place(at), true);
    }
}

/// The word that the config has for a value.
fn word(value: impl Serialize) -> String {
    let value = serde_json::to_value(value).expect("a word is plain data");
    value.as_str().unwrap_or_default().to_owned()
}

fn whole(out: &mut Out, merged: &Node, from: &[&str], to: &[&str]) {
    if let Some(entry) = merged.entry(from) {
        let mut entry: Entry = entry.clone();
        entry.node.original_key = Some(from.join("."));
        out.node.put(to, entry);
    }
}

/// Every variable that the project or any boundary asks to keep, so the initial process restart
/// leaves it in place for the boundaries that want it. Each boundary's own names still reach only
/// its tests and `custom`.
pub(crate) fn kept_names(form: &Form) -> Texts {
    let boundaries = form.boundaries.values();
    let more = boundaries.flat_map(|at| &at.value.variables.keep);
    let mut names: Texts = Vec::new();
    for at in form.project.value.checks.variables.keep.iter().chain(more) {
        if names.iter().all(|known| known.value != at.value) {
            names.push(at.clone());
        }
    }
    names
}

fn checks(out: &mut Out, checks: &Checks) {
    out.set(&["test", "budget"], checks.case_limit.as_ref());
    out.set(&["test", "fail-fast"], checks.fail_fast.as_ref());
    for kind in ["test", "lint", "format", "typecheck"] {
        out.set(&[kind, "parallel"], checks.parallel.as_ref());
    }
    out.set(&["cache", "reuse"], checks.reuse.as_ref());
    out.set(&["cache", "env-mode"], checks.variables.mode.as_ref());
    out.list(&["cache", "strip-session-env"], &checks.variables.remove);
    for (path, names) in &checks.data_names {
        out.set(&["cache", "data-names", path], Some(names));
    }
}

fn languages(out: &mut Out, form: &Form, merged: &Node) {
    let rust = &form.languages.rust;
    out.set(
        &["rust", "test", "share-builds"],
        rust.share_builds.as_ref(),
    );
    whole(
        out,
        merged,
        &["languages", "rust", "profile"],
        &["rust", "test", "profile"],
    );
    let python = &form.languages.python;
    out.set(
        &["python", "typecheck", "mypy", "incremental"],
        python.mypy_incremental.as_ref(),
    );
    // Without a word on it, a project's tsc may give way to a checker that says the same sooner.
    if let Some(tool) = &form.languages.typescript.tools.typecheck
        && tool.value.name() == Runner::Tsc.name()
    {
        out.word(&["typescript", "typecheck", "checker"], &place(tool), "tsc");
    }
}

fn skips(out: &mut Out, form: &Form) {
    let entries = form.skip.iter().enumerate().map(|(index, skip)| {
        let mut one = Out::at(&place(skip));
        let Skip {
            case,
            check,
            reason,
            until,
            owner,
        } = &skip.value;
        one.set(&["case"], Some(case));
        one.set(&["target"], check.as_ref());
        one.set(&["reason"], Some(reason));
        one.set(&["until"], Some(until));
        one.set(&["owner"], owner.as_ref());
        one.node.local_index = Some(index);
        one.node
    });
    let entries: Vec<Node> = entries.collect();
    if let Some(first) = entries.first() {
        let source = first.source.clone();
        out.node(&["skip"], Node::new(Value::Array(entries), source));
    }
}
