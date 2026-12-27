//! A test that no group of its boundary takes. It never runs, so its red is never seen, and this
//! says so.

use super::made::Made;
use super::usual::{TOOLS, TargetCheck, target_checks};
use crate::config::RustBuild;
use crate::config::form::keys::boundary::{Kind, Switch};
use crate::config::form::keys::words::Language;
use crate::config::form::lower::Model;
use crate::config::form::lower::lane::Lane;
use crate::config::keys::target::Runner;
use crate::config::tree::{Node, Value};
use crate::init::tree::{join, within};
use fastgate_diag::{Diagnostic, codes::config::UNRUN_TESTS};
use std::collections::BTreeSet;

/// As many names as a person reads at once.
const NAMED: usize = 3;

/// A warning for each boundary whose groups leave out a test, when all groups are made: one of
/// another boundary may run it.
pub(crate) fn tell(model: &mut Model<'_>, lanes: &[Lane<'_>]) {
    let checks = target_checks(model);
    let rust = std::cell::OnceCell::new();
    let told: Vec<Diagnostic> = lanes
        .iter()
        .filter_map(|lane| told(model, lanes, lane, &checks, &rust))
        .collect();
    model.warnings.extend(told);
}

fn told<'a>(
    model: &'a Model<'_>,
    lanes: &[Lane<'_>],
    lane: &Lane<'_>,
    checks: &[TargetCheck<'_>],
    rust: &std::cell::OnceCell<Packages<'a>>,
) -> Option<Diagnostic> {
    let test = lane.boundary().test.as_ref()?;
    let groups = lane.boundary().groups().next().is_some();
    if !groups || by_command(lane) || runs_a_copy(model, lane) {
        return None;
    }
    let is_rust = lane
        .language
        .is_some_and(|lang| lang.value == Language::Rust);
    let mut unknown = None;
    let left = if is_rust {
        let restricted = lane
            .boundary()
            .groups()
            .all(|(_, at)| !at.value.packages.is_empty() || at.value.root.is_some());
        if !restricted {
            return None;
        }
        missing(model, lanes, lane, rust.get_or_init(|| packages(model)))
    } else {
        let mut files = left(model, lane, checks, &mut unknown);
        files.retain(|path| !lanes.iter().any(|other| answers(other, lane, path)));
        files
    };
    let why = message(lane.name, &left, is_rust).or(unknown)?;
    let warning = Diagnostic::warning(&UNRUN_TESTS, why);
    Some(test.source.place(warning, &test.key))
}

fn message(boundary: &str, left: &[String], rust: bool) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let names: Vec<_> = left
        .iter()
        .take(NAMED)
        .map(|path| format!("`{path}`"))
        .collect();
    let more = match left.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let names = names.join(", ");
    if rust {
        let what = if left.len() == 1 {
            "package"
        } else {
            "packages"
        };
        return Some(format!(
            "no group of `{boundary}` selects Rust {what} {names}{more}. Add the missing names to `packages` of a group"
        ));
    }
    Some(format!(
        "no group of `{boundary}` runs {names}{more}. Add the folder to `files` of a group. A group with \
         `when: asked` runs only by its name"
    ))
}

/// The same package name can occur in two workspaces. Count the manifest with it.
type Packages<'a> = BTreeSet<(&'a str, &'a str, Option<&'a str>)>;

fn packages<'a>(model: &'a Model<'_>) -> Packages<'a> {
    let mut selected = BTreeSet::new();
    let Some(table) = model.out.node.at(&["target"]).and_then(Node::table) else {
        return selected;
    };
    for entry in table.entries.values() {
        let target = &entry.node;
        if super::usual::word(target, "runner") != Runner::Rust.name() {
            continue;
        }
        let manifest = super::usual::word(target, "manifest");
        if let Some(Value::Array(names)) = target.at(&["packages"]).map(|n| &n.value) {
            for name in names {
                if let Value::String(name) = &name.value {
                    let (name, version) = RustBuild::package_spec(name);
                    selected.insert((manifest, name, version));
                }
            }
        }
    }
    selected
}

fn missing(
    model: &Model<'_>,
    lanes: &[Lane<'_>],
    lane: &Lane<'_>,
    selected: &Packages<'_>,
) -> Vec<String> {
    let mut left = Vec::new();
    for root in &lane.roots {
        let manifest = join(&root.value, "Cargo.toml");
        let members = model.facts.cargo_manifests(&root.value, &lane.globs);
        for (name, file) in members {
            let takes = |version: Option<&str>| {
                selected.contains(&(manifest.as_str(), name.as_str(), version))
            };
            if !takes(None)
                && !model
                    .facts
                    .cargo_version(&root.value, &file)
                    .is_some_and(|v| takes(Some(&v)))
                && !lanes.iter().any(|other| answers(other, lane, &file))
            {
                left.push(name);
            }
        }
    }
    left
}

/// Whether whoever wrote the boundary has a command for its tests, and so has said how they run.
fn by_command(lane: &Lane<'_>) -> bool {
    let mut custom = lane.boundary().custom.values();
    custom.any(|custom| custom.value.kind.value == Kind::Test)
}

/// Whether the boundary `other` has the file of `lane` too and says what happens with it: a command
/// of its own runs its tests, nobody shall run them, or it holds the file more closely.
fn answers(other: &Lane<'_>, lane: &Lane<'_>, path: &str) -> bool {
    let test = other.boundary().test.as_ref();
    let off = test.is_some_and(|test| matches!(test.value, Switch::Switch(false)));
    other.globs.holds(path)
        && (off || by_command(other) || closeness(other, path) > closeness(lane, path))
}

/// How deep the folder lies from which a glob of the boundary leads to the file.
fn closeness(lane: &Lane<'_>, path: &str) -> usize {
    let bases = lane.globs.bases.iter().map(|base| base.path.as_str());
    let above = bases.filter(|base| within(path, base));
    above.map(str::len).max().unwrap_or_default()
}

/// Whether a group runs in a folder that a recipe makes, where the files have other names.
fn runs_a_copy(model: &Model<'_>, lane: &Lane<'_>) -> bool {
    lane.boundary().groups().any(|(_, group)| {
        let made = Made::of(model, lane, &group.value);
        let own = group.value.root.as_ref();
        let mut roots = lane.roots.iter().chain(own);
        roots.any(|root| made.holds(&root.value))
    })
}

/// The files of the boundary that one of its test tools takes for a test and that no check runs.
fn left(
    model: &Model<'_>,
    lane: &Lane<'_>,
    checks: &[TargetCheck<'_>],
    unknown: &mut Option<String>,
) -> Vec<String> {
    let (own, others): (Vec<&TargetCheck<'_>>, Vec<&TargetCheck<'_>>) = checks
        .iter()
        .partition(|target| target.boundary == lane.name);
    let mut left = Vec::new();
    for base in &lane.globs.bases {
        let mut tools = TOOLS.to_vec();
        tools.retain(|tool| leaves_some(&own, *tool, &base.path));
        // Most groups name no files. To list every folder then would cost each run time for nothing.
        if tools.is_empty() {
            continue;
        }
        model.facts.each_file(base, &mut |path| {
            let is_test = || tools.iter().any(|tool| model.facts.takes(*tool, path));
            // Its own groups run nearly every one, so they are asked first.
            let ran = || {
                own.iter()
                    .chain(&others)
                    .any(|target| target.runs(model.facts, path))
            };
            if !lane.globs.holds(path) {
                return;
            }
            if is_test() && !ran() {
                left.push(path.to_owned());
            } else if unknown.is_none()
                && tools.contains(&Runner::Vitest)
                && let Some(rule) = model.facts.unread(Runner::Vitest, path)
                && !checks.iter().any(|c| c.tool == Runner::Vitest && c.includes(path))
            {
                *unknown = Some(format!(
                    "`{}` sets `{}` dynamically. Fastgate cannot verify that the groups of `{}` cover every Vitest file",
                    rule.file, rule.key, lane.name
                ));
            }
        });
    }
    left.sort_unstable();
    left.dedup();
    left
}

/// Whether the boundary has groups for this tool and none of them runs all that lies in `folder`.
fn leaves_some(own: &[&TargetCheck<'_>], tool: Runner, folder: &str) -> bool {
    let mut groups = own.iter().filter(|target| target.tool == tool).peekable();
    groups.peek().is_some() && !groups.any(|target| target.runs_all(folder))
}
