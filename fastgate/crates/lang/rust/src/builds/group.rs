//! Which declared Rust targets build with one Cargo call, and which of them do so in one run.
//!
//! Targets join a group when they agree on everything that changes how Cargo builds or when it may
//! build it, apart from the packages, features and target kinds they name: folder, command
//! wrapper, variables, steps (those of every target that runs it as a part included), manifest,
//! output folder and profile. The group's call names every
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
//! selects one builds the whole group when the build folder already holds the group's build, and
//! else that target alone. `[rust] one-target` fixes it to `"group"` or `"alone"`.
//!
//! A target that a run narrows to the packages an edit reaches has a group of its own too: its
//! whole declared build, which it takes its tests from when the build folder already holds it.
//!
//! The targets of a run that write one output folder fund each other's builds with their threads,
//! because a target waits while another builds in the same output folder: Cargo builds one folder
//! at a time. Each build then takes the threads of the targets that wait for it, as the folder's
//! ledger in [`super::funded`] shows them.

use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::{
    BuildSettings, Config, Loaded, Run, RunKind, RustBuild, RustGroup, RustShare, RustTargets,
    RustTest,
};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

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
    let waits = waits_in(config, selection);
    declared(config)
        .into_iter()
        .filter_map(|mut group| {
            let members: Vec<String> = group
                .members
                .iter()
                .filter(|name| selected.contains(name.as_str()))
                .cloned()
                .collect();
            let recipes: BTreeSet<_> = members
                .iter()
                .filter_map(|name| waits.get(name.as_str()))
                .flatten()
                .collect();
            if recipes.len() > 1 {
                return None;
            }
            let together = match (members.len(), config.rust.one_target) {
                (0, _) | (1, OneTarget::Alone) => false,
                (1, OneTarget::Auto) => {
                    group.only_held = true;
                    true
                }
                _ => true,
            };
            together.then_some((members, group))
        })
        .collect()
}

/// The steps each run of `selection` waits for before it builds, once for each of its leaves: its
/// own, and those of the target that selects it as a part. A group's call builds every member, so
/// its selected members must all wait for the same steps, or the call of one that waits for fewer
/// builds the others before their steps ran, and they read that build.
fn waits_in<'c>(
    config: &'c Config,
    selection: &[String],
) -> BTreeMap<&'c str, BTreeSet<BTreeSet<&'c str>>> {
    let mut waits: BTreeMap<&str, BTreeSet<BTreeSet<&str>>> = BTreeMap::new();
    for (name, run) in selection
        .iter()
        .filter_map(|t| config.runs.get_key_value(t.as_str()))
    {
        let own = |run: &'c Run| run.needs.iter().map(String::as_str);
        match &run.kind {
            RunKind::Parts(parts) => {
                for (part, leaf) in parts
                    .iter()
                    .filter_map(|p| config.runs.get_key_value(p.as_str()))
                {
                    let steps = own(run).chain(own(leaf)).collect();
                    waits.entry(part.as_str()).or_default().insert(steps);
                }
            }
            _ => {
                waits
                    .entry(name.as_str())
                    .or_default()
                    .insert(own(run).collect());
            }
        }
    }
    waits
}

/// The first run of a group that agrees, and the steps its parents wait for.
type Agreement<'c> = (&'c Run, BTreeSet<&'c str>);

/// Every declared group of two or more targets, in target name order.
pub fn declared(config: &Config) -> Vec<RustGroup> {
    let mut agreeing: Vec<(Agreement<'_>, Vec<RustShare>)> = Vec::new();
    for (name, run) in &config.runs {
        let RunKind::Rust(test) = &run.kind else {
            continue;
        };
        let Some(share) = share(name, test) else {
            continue;
        };
        let waits = parents_wait_for(config, name);
        let joins =
            |((first, theirs), _): &&mut (Agreement<'_>, _)| *theirs == waits && agree(first, run);
        match agreeing.iter_mut().find(joins) {
            Some((_, shares)) => shares.push(share),
            None => agreeing.push(((run, waits), vec![share])),
        }
    }
    agreeing
        .into_iter()
        .map(|((first, _), shares)| {
            let build_settings = match &first.kind {
                RunKind::Rust(test) => test.build.settings.clone(),
                _ => BuildSettings::default(),
            };
            group(keeping_features_apart(shares), build_settings)
        })
        .filter(|group| group.members.len() >= 2)
        .collect()
}

/// The whole build the target `name` declares, for a run that narrows it to a part of that. Only a
/// target that leaves its packages to Cargo and sets no features is narrowed, so its words say the
/// same in the group's call.
pub(crate) fn whole(name: &str, build: &RustBuild) -> RustGroup {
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
        build_settings,
        only_held: false,
    };
    for share in shares {
        join(&mut group, share);
    }
    group
}

/// The builds a Rust target's threads fund together with the other targets a run starts with it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuildPool {
    /// Every Cargo build of the targets that write the output folder this key names. They run one
    /// at a time, so each may use the threads of those that wait.
    Folder(String),
    /// The one build of the group at this place in the run's groups, which one member makes and
    /// the others read back.
    Group(usize),
}

/// The pool a Rust target's builds join in a run whose groups that build together are `groups`,
/// from [`together`]. A target that `meets` the run's other targets in its output folder's ledger
/// pools every build by that folder. Any other pools only its group's one build. `None` for a
/// target of another runner, one that runs documentation tests alone, or one outside every group
/// that joins no ledger.
pub fn pool(config: &Config, groups: &[Vec<String>], name: &str, meets: bool) -> Option<BuildPool> {
    if meets && let Some(folder) = config.runs.get(name).and_then(output_folder) {
        return Some(BuildPool::Folder(folder));
    }
    groups
        .iter()
        .position(|members| members.iter().any(|member| member == name))
        .map(BuildPool::Group)
}

/// The Cargo output folder a Rust target writes, as a key two targets share when they agree on
/// every setting that chooses it: folder, command wrapper, manifest, output folder, Cargo profile
/// name and the variables that can choose it. This key is for funding builds that write to the same
/// output folder, so it leaves out every other variable, those that tune a build's profile, flags
/// or jobs included: Cargo locks the folder whatever those say, so two targets of one folder with a
/// key each would wait for each other's builds and lend them no thread, while two folders under one
/// key only build in turn. `None` for a target of another runner, or one that runs documentation
/// tests alone, which builds no tests of its own.
pub fn output_folder(run: &Run) -> Option<String> {
    let RunKind::Rust(test) = &run.kind else {
        return None;
    };
    if test.doc_only {
        return None;
    }
    let build = &test.build;
    let mut digest = Sha256::new();
    let mut field = |bytes: &[u8]| {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    };
    let settings = [
        run.cwd
            .as_deref()
            .map(|cwd| cwd.as_os_str().as_encoded_bytes()),
        Some(build.manifest.as_bytes()),
        build.target_dir.as_deref().map(str::as_bytes),
        build.profile.as_deref().map(str::as_bytes),
    ];
    for setting in settings {
        // A tag keeps an unset setting apart from an empty one.
        match setting {
            Some(bytes) => {
                field(b"1");
                field(bytes);
            }
            None => field(b"0"),
        }
    }
    field(&(run.wrap.len() as u64).to_le_bytes());
    for word in &run.wrap {
        field(word.as_bytes());
    }
    for (name, value) in run.env.iter().filter(|(name, _)| chooses_folder(name)) {
        field(name.as_bytes());
        field(value.as_bytes());
    }
    Some(fastgate_base::hex::encode(&digest.finalize()[..16]))
}

/// Whether the variable `name` can choose Cargo's output folder or its lock: one that names the
/// folder or the target triple below it, an unstable flag that can change the layout, Cargo's
/// home, or one that chooses the toolchain or the home folder, where Cargo and rustup keep their
/// settings.
fn chooses_folder(name: &str) -> bool {
    const FOLDER: [&str; 5] = [
        "CARGO_HOME",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "CARGO_BUILD_TARGET",
    ];
    let name = name.to_ascii_uppercase();
    FOLDER.contains(&name.as_str())
        || name.starts_with("CARGO_UNSTABLE_")
        || name.starts_with("RUSTUP")
        || ["HOME", "USERPROFILE"].contains(&name.as_str())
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

/// The steps every target that runs `name` as a part waits for. A part's leaf waits for them
/// beside its own, so a Cargo call that builds it with a run whose parents wait for other steps
/// could build it before its steps made what it reads.
fn parents_wait_for<'c>(config: &'c Config, name: &str) -> BTreeSet<&'c str> {
    let parents = config.runs.values().filter(
        |run| matches!(&run.kind, RunKind::Parts(parts) if parts.iter().any(|part| part == name)),
    );
    parents
        .flat_map(|run| &run.needs)
        .map(String::as_str)
        .collect()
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
        && x.build.settings == y.build.settings
        && x.build.targets.is_default() == y.build.targets.is_default()
}

#[cfg(test)]
mod tests;
