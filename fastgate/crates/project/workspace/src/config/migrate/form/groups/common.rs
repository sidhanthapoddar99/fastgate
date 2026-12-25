//! What a group of tests and a command have in common: when they run, their limits, their
//! variables and the files that fastgate can't see itself.

use super::Leaf;
use crate::config::form::yaml::{Field, Yaml};
use crate::config::keys::reuse::Reuse;
use crate::config::keys::target::{CacheInputs, Runner, Selection, TargetDef};
use crate::config::migrate::form::braces;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::{Member, Planned};
use std::time::Duration;

/// The values that hold when nobody writes them.
pub(super) const NORMAL: [(&str, &str); 3] =
    [("when", "always"), ("limit", "60m"), ("case-limit", "30s")];

pub(super) fn write(
    draft: &mut Draft<'_>,
    boundary: &Planned<'_>,
    member: &Member<'_>,
    leaf: &mut Leaf,
) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    let comment = draft.comments.take(&member.target.source);
    if own(draft, boundary, member, "description") {
        draft.copy(&mut leaf.map, "description", &at("description"));
    }
    for (key, old, list) in [
        ("reads", "reads", &def.reads),
        ("writes", "rewrites", &def.rewrites),
        (
            "container-images",
            "container-images",
            &def.container_images,
        ),
    ] {
        let list = draft.list(list);
        draft.put(&mut leaf.map, key, list, &at(old));
    }
    for (name, value) in &def.env {
        let comment = draft.comments.copy(&value.source);
        leaf.env.push(Field {
            key: name.clone(),
            value: braces::word(&value.value).into(),
            comment,
        });
    }
    values(draft, member, leaf);
    gone(draft, member);
    leaf.comment = comment.all_above();
}

/// Whether the target says it itself and does not take it from its boundary.
fn own(draft: &Draft<'_>, boundary: &Planned<'_>, member: &Member<'_>, key: &str) -> bool {
    let place = |path: &[&str]| draft.entry(path).map(|entry| entry.key_source.clone());
    let mine = place(&["target", member.old, key]);
    mine.is_some() && mine != place(&["boundary", boundary.old, key])
}

fn values(draft: &mut Draft<'_>, member: &Member<'_>, leaf: &mut Leaf) {
    let def = &member.target.value;
    let when = match when(draft, member) {
        Selection::Default => "always",
        Selection::Affected => "change",
        Selection::OptIn => "asked",
    };
    leaf.values.insert("when", when.into());
    let limit = def.timeout.as_ref().map(|limit| limit.value.as_str());
    let budget = def.budget.as_ref().map(|budget| budget.value.clone());
    let reports =
        !member.custom || def.per_file.is_some() || def.junit.as_ref().is_some_and(|j| j.value);
    // A command without a list of tests is one case, so the shorter of its two limits ends it.
    let limit = match budget.as_deref().filter(|_| !reports) {
        Some(budget) if time(budget) < time(limit.unwrap_or("60m")) => Some(budget),
        _ => limit,
    };
    leaf.values.insert("limit", same(limit, "60m").into());
    if reports {
        let budget = budget.or_else(|| wide(draft, def.runner, "budget"));
        leaf.values
            .insert("case-limit", same(budget.as_deref(), "30s").into());
    }
    let parallel = def.parallel.as_ref().map(|on| on.value);
    if member.custom {
        if parallel.is_some_and(|on| on || names_threads(def) || def.per_file.is_some()) {
            draft.copy(
                &mut leaf.map,
                "parallel",
                &["target", member.old, "parallel"],
            );
        }
    } else {
        let wide = || wide(draft, def.runner, "parallel").map(|on| on != "false");
        leaf.values
            .insert("parallel", parallel.or_else(wide).unwrap_or(true).into());
    }
    leaf.values.insert("reuse", reuse(draft, member));
    let wrap = def
        .wrap
        .as_ref()
        .map(|wrap| wrap.value.clone())
        .unwrap_or_default();
    leaf.values.insert("wrap", Yaml::Words(wrap));
}

/// Whether the command says itself that it uses the threads that fastgate gives it. Then `true` is
/// the normal value, else `false`.
fn names_threads(def: &TargetDef) -> bool {
    let words = def
        .command
        .iter()
        .chain(&def.wrap)
        .flat_map(|words| &words.value);
    let mut words = words.chain(def.env.values().map(|value| &value.value));
    words.any(|word| word.contains("FASTGATE_LEASE_THREADS"))
}

/// The parts of a `parts` target ran whenever that target did.
fn when(draft: &Draft<'_>, member: &Member<'_>) -> Selection {
    let parent = draft.old.project.target.values().find(|target| {
        let parts = target.value.parts.iter().flat_map(|parts| &parts.value);
        parts.into_iter().any(|part| part.value == member.old)
    });
    parent.map_or(member.target.value.selection, |parent| {
        parent.value.selection
    })
}

fn reuse(draft: &mut Draft<'_>, member: &Member<'_>) -> Yaml {
    let def = &member.target.value;
    let external = draft.old.project.external.values();
    let outside = external
        .flat_map(|external| &external.value.targets)
        .any(|target| target.value == member.old);
    let bound = def
        .path_independent
        .as_ref()
        .is_some_and(|free| !free.value);
    if bound {
        let text = "goes: without it a pass of another folder would count, so this runs every time \
                    now (`reuse: false`). Delete that line when the folder changes nothing";
        draft.note_at(
            NoteKind::Changed,
            &["target", member.old, "path-independent"],
            text,
        );
    }
    if def.cache_inputs == CacheInputs::Never || outside || bound {
        return false.into();
    }
    match draft.old.project.cache.reuse.value {
        Reuse::Parts => true.into(),
        Reuse::Whole => "whole".into(),
        Reuse::Nothing => false.into(),
    }
}

/// A value of the runner's language, else of all tests.
fn wide(draft: &Draft<'_>, runner: Runner, key: &str) -> Option<String> {
    let language = match runner {
        Runner::Rust => Some("rust"),
        Runner::Go => Some("go"),
        Runner::Pytest => Some("python"),
        Runner::Vitest | Runner::Jest | Runner::Bun => Some("typescript"),
        _ => None,
    };
    let of_language = |tail: &[&str]| {
        let path: Vec<_> = language.into_iter().chain(tail.iter().copied()).collect();
        (path.len() > tail.len()).then(|| draft.old.tree.at(&path))?
    };
    let node = of_language(&["test", key])
        .or_else(|| (key == "parallel").then(|| of_language(&[key]))?)
        .or_else(|| draft.old.tree.at(&["test", key]))?;
    Some(match node.to_json() {
        serde_json::Value::String(text) => text,
        other => other.to_string(),
    })
}

/// `text`, or `normal` when both are the same time.
fn same(text: Option<&str>, normal: &str) -> String {
    match text {
        Some(text) if time(text) != time(normal) => text.to_owned(),
        _ => normal.to_owned(),
    }
}

fn time(text: &str) -> Duration {
    fastgate_base::duration::parse(text).unwrap_or(Duration::MAX)
}

/// Old settings of any target that have no place, and what stands in for them.
fn gone(draft: &mut Draft<'_>, member: &Member<'_>) {
    let used_nowhere = "goes, because nothing used it";
    for (key, text) in [
        ("tier", "goes, because `limit` is enough"),
        ("covered-by", used_nowhere),
        ("git-ignore", "goes: it did nothing since 0.8.0"),
        (
            "follows",
            "goes: a check always follows the files of its boundary",
        ),
        ("version", used_nowhere),
    ] {
        draft.note_at(NoteKind::Dropped, &["target", member.old, key], text);
    }
    let reaches: Vec<_> = member
        .target
        .value
        .reaches
        .iter()
        .map(|to| to.value.clone())
        .collect();
    if !reaches.is_empty() {
        let text = format!(
            "goes: to run `{}` after a change here, name this boundary in its `uses`",
            reaches.join("`, `")
        );
        draft.note_at(NoteKind::ByHand, &["target", member.old, "reaches"], text);
    }
}
