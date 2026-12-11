//! Which declared Rust targets build with one Cargo call, and which of them do so in one run.
//!
//! Targets join a group when they agree on everything that changes how Cargo builds or when it may
//! build it, apart from the packages, features and target kinds they name: folder, command
//! wrapper, variables, steps, manifest, output folder and profile. The group's call names every
//! member's packages, turns each member's features on in its own package by writing them
//! `package/feature`, and selects every target kind a member names; each member takes only its
//! own tests from it. Targets that take Cargo's default kinds group only with each other, because
//! a call that names kinds no longer selects Cargo's defaults.
//!
//! A target keeps its own build when Cargo cannot say its part of that call: it names no packages,
//! so Cargo picks them; it runs documentation tests alone; or it sets features and names several
//! packages, names its package by anything but its name, or turns on a feature of another
//! package, because then no `package/feature` keeps the feature to the target's own package.
//!
//! One call builds a package once, with every feature any member asks of it. So a target with
//! features also keeps its own build when another member names its package and asks other
//! features of it, or none, or names a package by a spelling that could be its package: otherwise
//! that member's tests would run on the target's features. A member's features still
//! reach other members' packages where Cargo's own feature rules carry them, as they would in one
//! `cargo test` for the whole workspace with those features on.
//!
//! The group is the declared set, not the selected one, so the features Cargo picks never follow
//! a run's selection.
//!
//! A run that selects two or more targets of a group builds the whole group once. A run that
//! selects one builds it alone unless `[rust] one-target = "group"`.

use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::{
    Config, Loaded, Run, RunKind, RustBuild, RustGroup, RustShare, RustTargets, RustTest,
};
use std::borrow::Cow;
use std::collections::BTreeSet;

/// The config a run with `selection` uses: each selected Rust target that builds with its group
/// carries that group. Unchanged when no target does.
pub fn for_run<'a>(config: &'a Config, selection: &[String]) -> Cow<'a, Config> {
    let chosen = chosen(config, selection);
    if chosen.is_empty() {
        return Cow::Borrowed(config);
    }
    let mut planned = config.clone();
    plan(&mut planned, chosen);
    Cow::Owned(planned)
}

/// `loaded` with the config [`for_run`] gives. A target's reused pass is keyed by the build its run
/// plans for it, so whatever keys passes reads this, not the config as loaded.
pub fn loaded_for_run<'a>(loaded: &'a Loaded, selection: &[String]) -> Cow<'a, Loaded> {
    let chosen = chosen(&loaded.config, selection);
    if chosen.is_empty() {
        return Cow::Borrowed(loaded);
    }
    let mut planned = loaded.clone();
    plan(&mut planned.config, chosen);
    Cow::Owned(planned)
}

fn plan(config: &mut Config, chosen: Vec<(Vec<String>, RustGroup)>) {
    for (names, group) in chosen {
        for name in names {
            if let Some(RunKind::Rust(test)) = config.runs.get_mut(&name).map(|run| &mut run.kind) {
                test.build.group = Some(Box::new(group.clone()));
            }
        }
    }
}

/// The selected members of each group that builds together in a run with `selection`, by the
/// names their leaves run under. Every member waits for the group's one build, so a coordinator
/// can fund that build with all of their threads.
pub fn together(config: &Config, selection: &[String]) -> Vec<Vec<String>> {
    chosen(config, selection)
        .into_iter()
        .map(|(members, _)| members)
        .collect()
}

/// For each group that builds together in this run: its selected members and its build.
fn chosen(config: &Config, selection: &[String]) -> Vec<(Vec<String>, RustGroup)> {
    if !config.rust.build_once {
        return Vec::new();
    }
    let selected: BTreeSet<&str> = selection
        .iter()
        .flat_map(|target| config.execution_names(target))
        .collect();
    declared(config)
        .into_iter()
        .filter_map(|group| {
            let members: Vec<String> = group
                .members
                .iter()
                .filter(|name| selected.contains(name.as_str()))
                .cloned()
                .collect();
            let together = members.len() >= 2
                || members.len() == 1 && config.rust.one_target == OneTarget::Group;
            together.then_some((members, group))
        })
        .collect()
}

/// Every declared group of two or more targets, in target name order.
pub fn declared(config: &Config) -> Vec<RustGroup> {
    let mut agreeing: Vec<(&Run, Vec<RustShare>)> = Vec::new();
    for (name, run) in &config.runs {
        let RunKind::Rust(test) = &run.kind else {
            continue;
        };
        let Some(share) = share(name, test) else {
            continue;
        };
        match agreeing.iter_mut().find(|(first, _)| agree(first, run)) {
            Some((_, shares)) => shares.push(share),
            None => agreeing.push((run, vec![share])),
        }
    }
    agreeing
        .into_iter()
        .map(|(_, shares)| group(keeping_features_apart(shares)))
        .filter(|group| group.members.len() >= 2)
        .collect()
}

/// One call for `shares`, in their order.
fn group(shares: Vec<RustShare>) -> RustGroup {
    let mut group = RustGroup {
        members: Vec::new(),
        packages: Vec::new(),
        features: Vec::new(),
        targets: RustTargets::default(),
        shares: Vec::new(),
    };
    for share in shares {
        join(&mut group, share);
    }
    group
}

/// `shares` without every share whose features would reach another share's tests, judged against
/// all of `shares`, so the order they come in never changes which stay.
fn keeping_features_apart(shares: Vec<RustShare>) -> Vec<RustShare> {
    let stays: Vec<bool> = shares
        .iter()
        .map(|share| features_stay_own(share, &shares))
        .collect();
    shares
        .into_iter()
        .zip(stays)
        .filter_map(|(share, stays)| stays.then_some(share))
        .collect()
}

/// Whether the share's features turn on for its own tests alone: it has none, or every other share
/// that names its one package asks the same features of it, and no other share names a package by
/// a spelling that only Cargo can match to a name.
fn features_stay_own(share: &RustShare, shares: &[RustShare]) -> bool {
    if share.features.is_empty() {
        return true;
    }
    let mine: BTreeSet<&String> = share.features.iter().collect();
    shares
        .iter()
        .filter(|other| other.name != share.name)
        .all(|other| {
            other.packages.iter().all(|spec| match name_of(spec) {
                Some(name) => {
                    !share.packages.iter().any(|own| own == name)
                        || other.features.iter().collect::<BTreeSet<_>>() == mine
                }
                None => false,
            })
        })
}

/// The package name a spec names: the spec itself or the name before its `@version`. `None` for a
/// URL or a path.
fn name_of(spec: &str) -> Option<&str> {
    let name = spec.split_once('@').map_or(spec, |(name, _)| name);
    plain(name).then_some(name)
}

/// Adds a member's share to its group's one call.
fn join(group: &mut RustGroup, share: RustShare) {
    group.members.push(share.name.clone());
    extend_once(&mut group.packages, &share.packages);
    extend_once(&mut group.features, &share.features);
    group.targets = union(&group.targets, &share.targets);
    group.shares.push(share);
}

/// Every target kind either set selects, with their named tests each once.
fn union(a: &RustTargets, b: &RustTargets) -> RustTargets {
    let mut named = a.named.clone();
    extend_once(&mut named, &b.named);
    RustTargets {
        lib: a.lib || b.lib,
        bins: a.bins || b.bins,
        tests: a.tests || b.tests,
        named,
    }
}

/// Adds each of `more` that `list` lacks, in order.
pub(crate) fn extend_once(list: &mut Vec<String>, more: &[String]) {
    for item in more {
        if !list.contains(item) {
            list.push(item.clone());
        }
    }
}

/// The target's part of its group's call, or `None` when it keeps its own build.
fn share(name: &str, test: &RustTest) -> Option<RustShare> {
    if test.doc_only || test.build.packages.is_empty() || test.build.group.is_some() {
        return None;
    }
    Some(RustShare {
        name: name.to_owned(),
        packages: test.build.packages.clone(),
        features: qualified(&test.build)?,
        targets: test.build.targets.clone(),
    })
}

/// The target's features written `package/feature`, so each turns on in the target's own package
/// alone in a call that names other packages too; `None` when no such spelling keeps them there.
fn qualified(build: &RustBuild) -> Option<Vec<String>> {
    let words = feature_words(&build.features);
    if words.is_empty() {
        return Some(Vec::new());
    }
    let [package] = build.packages.as_slice() else {
        return None;
    };
    if !plain(package) {
        return None;
    }
    words
        .into_iter()
        .map(|word| {
            let feature = match word.split_once('/') {
                Some((owner, feature)) if owner == package => feature,
                Some(_) => return None,
                None => word,
            };
            plain_feature(feature).then(|| format!("{package}/{feature}"))
        })
        .collect()
}

/// The features `features` turns on, one word each, as Cargo splits its `--features` list.
fn feature_words(features: &[String]) -> Vec<&str> {
    features
        .iter()
        .flat_map(|list| list.split(|c: char| c == ',' || c.is_whitespace()))
        .filter(|word| !word.is_empty())
        .collect()
}

/// A package named by its name, which `name/feature` can name again.
fn plain(package: &str) -> bool {
    !package.is_empty()
        && package
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// A feature of the package itself, not a dependency's or a dependency's own name.
fn plain_feature(feature: &str) -> bool {
    !feature.is_empty() && !feature.contains(['/', ':', '?'])
}

/// Whether two Rust runs build the same way apart from their packages, features and kinds. Kinds
/// merge only between targets that each name theirs.
fn agree(a: &Run, b: &Run) -> bool {
    let (RunKind::Rust(x), RunKind::Rust(y)) = (&a.kind, &b.kind) else {
        return false;
    };
    a.cwd == b.cwd
        && a.wrap == b.wrap
        && a.env == b.env
        && a.needs == b.needs
        && x.build.manifest == y.build.manifest
        && x.build.target_dir == y.build.target_dir
        && x.build.profile == y.build.profile
        && x.build.targets.is_default() == y.build.targets.is_default()
}

#[cfg(test)]
mod tests;
