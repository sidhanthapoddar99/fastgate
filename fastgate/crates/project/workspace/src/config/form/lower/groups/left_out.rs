//! A test that no group of its boundary takes. It never runs, so its red is never seen, and this
//! says so.

use super::made::Made;
use super::usual::{TOOLS, runs, runs_all, word};
use crate::config::form::keys::boundary::{Kind, Switch};
use crate::config::form::lower::Model;
use crate::config::form::lower::lane::Lane;
use crate::config::keys::target::Runner;
use crate::config::tree::Node;
use crate::init::tree::within;
use fastgate_diag::{Diagnostic, codes::config::UNRUN_TESTS};

/// As many names as a person reads at once.
const NAMED: usize = 3;

/// A warning for each boundary whose groups leave out a test, when all groups are made: one of
/// another boundary may run it.
pub(crate) fn tell(model: &mut Model<'_>, lanes: &[Lane<'_>]) {
    let told: Vec<Diagnostic> = lanes
        .iter()
        .filter_map(|lane| told(model, lanes, lane))
        .collect();
    model.warnings.extend(told);
}

fn told(model: &Model<'_>, lanes: &[Lane<'_>], lane: &Lane<'_>) -> Option<Diagnostic> {
    let test = lane.boundary().test.as_ref()?;
    let groups = lane.boundary().groups().next().is_some();
    if !groups || by_command(lane) || runs_a_copy(model, lane) {
        return None;
    }
    let mut left = left(model, lane);
    left.retain(|path| !lanes.iter().any(|other| answers(other, lane, path)));
    let names: Vec<_> = left
        .iter()
        .take(NAMED)
        .map(|path| format!("`{path}`"))
        .collect();
    let more = match left.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let why = format!(
        "no group of `{}` runs {}{more}. Add the folder to `files` of a group. A group with \
         `when: asked` runs only by its name",
        lane.name,
        names.join(", ")
    );
    let warning = Diagnostic::warning(&UNRUN_TESTS, why);
    (!left.is_empty()).then(|| test.source.place(warning, &test.key))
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
fn left(model: &Model<'_>, lane: &Lane<'_>) -> Vec<String> {
    let targets = model.out.node.at(&["target"]).and_then(Node::table);
    let targets = targets.into_iter().flat_map(|table| table.entries.values());
    let targets = targets.map(|entry| &entry.node);
    let (own, others): (Vec<&Node>, Vec<&Node>) =
        targets.partition(|target| word(target, "boundary") == lane.name);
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
                    .any(|target| runs(model.facts, target, path))
            };
            if is_test() && lane.globs.holds(path) && !ran() {
                left.push(path.to_owned());
            }
        });
    }
    left.sort_unstable();
    left.dedup();
    left
}

/// Whether the boundary has groups for this tool and none of them runs all that lies in `folder`.
fn leaves_some(own: &[&Node], tool: Runner, folder: &str) -> bool {
    let mut groups = own
        .iter()
        .filter(|target| word(target, "runner") == tool.name())
        .peekable();
    groups.peek().is_some() && !groups.any(|target| runs_all(target, folder))
}
