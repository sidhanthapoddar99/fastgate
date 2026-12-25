//! Which declared Rust targets build with one Cargo call, and which of them do so in one run.
//!
//! Targets join a group when they agree on everything that changes how Cargo builds or when it may
//! build it, apart from the packages, features and target kinds they name: folder, command
//! wrapper, variables, steps (those of every target that runs it as a part included), manifest,
//! output folder and profile. The group's call names every
//! member's packages, turns each member's features on in its own package by writing them
//! `package/feature`, and selects every target kind a member names; each member takes only its
//! own tests from it. Targets that take Cargo's default kinds group only with each other, because
//! a call that names kinds no longer selects Cargo's defaults. A target that names its kinds is a
//! guest of their group when they test each of its packages, as [`guests`] says: it builds with
//! them beside a member that runs, and alone in every other run.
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
//! selects one builds the whole group when the build folder already holds the group's build, and
//! else that target alone. `[rust] one-target` fixes it to `"group"` or `"alone"`.
//!
//! A target that a run narrows to the packages an edit reaches keeps the group that the run plans
//! for it. One without such a group gets one of its own: its whole declared build, which it takes
//! its tests from when the build folder already holds it.

use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::{
    BuildSettings, Config, Loaded, PrerequisiteId, Run, RunKind, RustBuild, RustGroup, RustShare,
    RustTargets, RustTest,
};
use guests::Declared;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

mod guests;

/// `loaded` with the config a run with `selection` uses: each selected Rust target that builds with
/// its group carries that group. Unchanged when no target does. A target's reused pass is keyed by
/// the build its run plans for it, so whatever keys passes reads this, not the config as loaded.
pub fn loaded_for_run<'a>(loaded: &'a Loaded, selection: &[String]) -> Cow<'a, Loaded> {
    let chosen = chosen(&loaded.config, selection);
    if chosen.is_empty() {
        return Cow::Borrowed(loaded);
    }
    let mut planned = loaded.clone();
    for (names, group) in chosen {
        for name in names {
            let run = planned.config.runs.get_mut(&name);
            if let Some(RunKind::Rust(test)) = run.map(|run| &mut run.kind) {
                test.build.group = Some(Box::new(group.clone()));
            }
        }
    }
    Cow::Owned(planned)
}

/// The selected targets that plan the same build in this run, with the group they plan it with.
fn chosen(config: &Config, selection: &[String]) -> Vec<(Vec<String>, RustGroup)> {
    if !config.rust.build_once {
        return Vec::new();
    }
    let selected: BTreeSet<&str> = selection
        .iter()
        .flat_map(|target| config.execution_names(target))
        .collect();
    let waits = waits_in(config, selection);
    let of = |shares: &[RustShare]| -> Vec<String> {
        let names = shares.iter().map(|share| &share.name);
        let run = names.filter(|name| selected.contains(name.as_str()));
        run.cloned().collect()
    };
    let mut chosen = Vec::new();
    for mut group in declared(config) {
        let (mut members, guests) = (of(&group.shares), of(&group.guests));
        if !wait_alike(&waits, &members) {
            members.clear();
        }
        let beside = !members.is_empty() && wait_alike(&waits, members.iter().chain(&guests));
        group
            .guests
            .retain(|share| beside && guests.contains(&share.name));
        // Guests do not count: from a cold folder, one member and its guests compile less in their
        // own builds than with the packages of members that do not run. A group of one member has
        // no such packages.
        let one = members.len() < 2 && (group.members.len() > 1 || group.guests.is_empty());
        if one && config.rust.one_target == OneTarget::Alone {
            continue;
        }
        group.only_held = one && config.rust.one_target == OneTarget::Auto;
        let as_guest = RustGroup {
            guest: true,
            ..group.clone()
        };
        chosen.extend([(members, group), (guests, as_guest)]);
    }
    chosen.retain(|(names, _)| !names.is_empty());
    chosen
}

/// Whether every one of `names` waits for the same prerequisites before it builds.
fn wait_alike<'n>(
    waits: &BTreeMap<&str, BTreeSet<BTreeSet<PrerequisiteId<'_>>>>,
    names: impl IntoIterator<Item = &'n String>,
) -> bool {
    let steps = names
        .into_iter()
        .filter_map(|name| waits.get(name.as_str()));
    steps.flatten().collect::<BTreeSet<_>>().len() <= 1
}

/// The prerequisites each run of `selection` waits for before it builds, once for each of its
/// leaves: its own, and those of the target that selects it as a part. A group's call builds every
/// member, so its selected members must all wait for the same prerequisites, or the call of one
/// that waits for fewer builds the others before their steps or recipes ran, and they read that
/// build.
fn waits_in<'c>(
    config: &'c Config,
    selection: &[String],
) -> BTreeMap<&'c str, BTreeSet<BTreeSet<PrerequisiteId<'c>>>> {
    let mut waits: BTreeMap<&str, BTreeSet<BTreeSet<PrerequisiteId<'c>>>> = BTreeMap::new();
    for (name, run) in selection
        .iter()
        .filter_map(|t| config.runs.get_key_value(t.as_str()))
    {
        match &run.kind {
            RunKind::Parts(parts) => {
                for (part, _) in parts
                    .iter()
                    .filter_map(|p| config.runs.get_key_value(p.as_str()))
                {
                    let prereqs = config.prerequisite_ids_for(part.as_str(), [name.as_str()]);
                    waits.entry(part.as_str()).or_default().insert(prereqs);
                }
            }
            _ => {
                let prereqs = config.prerequisite_ids_for(name.as_str(), []);
                waits.entry(name.as_str()).or_default().insert(prereqs);
            }
        }
    }
    waits
}

/// The first run of a group that agrees, and the prerequisites it and its parents wait for.
type Agreement<'c> = (&'c Run, BTreeSet<PrerequisiteId<'c>>);

/// Every declared group of two or more targets, its guests included.
pub fn declared(config: &Config) -> Vec<RustGroup> {
    let mut agreeing: Vec<(Agreement<'_>, Declared)> = Vec::new();
    for (name, run) in &config.runs {
        let RunKind::Rust(test) = &run.kind else {
            continue;
        };
        let Some(share) = share(name, test) else {
            continue;
        };
        let waits = waits_for(config, name);
        let joins =
            |((first, theirs), _): &&mut (Agreement<'_>, _)| *theirs == waits && agree(first, run);
        match agreeing.iter_mut().find(joins) {
            Some((_, declared)) => declared.add(share),
            None => {
                let mut declared = Declared::with(test.build.settings.clone());
                declared.add(share);
                agreeing.push(((run, waits), declared));
            }
        }
    }
    let groups = agreeing.into_iter().flat_map(|(_, found)| found.groups());
    groups
        .filter(|group| group.members.len() + group.guests.len() >= 2)
        .collect()
}

/// The build of all that the target `name` declares, for a run that narrows it to a part of that:
/// the one it plans with its group, or else its own, where the build folder holds that. Only a
/// target that sets no features is narrowed, so its words say the same in the group's call.
pub(crate) fn whole(name: &str, build: &RustBuild) -> RustGroup {
    if let Some(planned) = &build.group {
        return RustGroup::clone(planned);
    }
    let share = RustShare {
        name: name.to_owned(),
        packages: build.packages.clone(),
        features: build.features.clone(),
        targets: build.targets.clone(),
    };
    let mut group = group(vec![share], build.settings.clone());
    group.only_held = true;
    group
}

/// One call for `shares`, in their order.
fn group(shares: Vec<RustShare>, build_settings: BuildSettings) -> RustGroup {
    let mut group = RustGroup {
        members: Vec::new(),
        packages: Vec::new(),
        features: Vec::new(),
        targets: RustTargets::default(),
        shares: Vec::new(),
        guests: Vec::new(),
        build_settings,
        only_held: false,
        guest: false,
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

/// The prerequisites `name` and every target that runs `name` as a part wait for. A part's leaf
/// waits for its parents' prerequisites beside its own, so a Cargo call that builds it with a run
/// whose prerequisites differ could build it before its steps or recipes made what it reads.
fn waits_for<'c>(config: &'c Config, name: &'c str) -> BTreeSet<PrerequisiteId<'c>> {
    let parents = config.runs.iter().filter_map(|(parent, run)| {
        matches!(&run.kind, RunKind::Parts(parts) if parts.iter().any(|part| part == name))
            .then_some(parent.as_str())
    });
    config.prerequisite_ids_for(name, parents)
}

/// Whether two Rust runs build the same way apart from their packages, features and kinds.
fn agree(a: &Run, b: &Run) -> bool {
    let (RunKind::Rust(x), RunKind::Rust(y)) = (&a.kind, &b.kind) else {
        return false;
    };
    a.cwd == b.cwd
        && a.wrap == b.wrap
        && a.env == b.env
        && x.build.manifest == y.build.manifest
        && x.build.target_dir == y.build.target_dir
        && x.build.profile == y.build.profile
        && x.build.settings == y.build.settings
}

#[cfg(test)]
mod tests;
