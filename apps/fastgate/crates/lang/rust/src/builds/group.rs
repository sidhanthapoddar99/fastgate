//! Which declared Rust targets build with one Cargo call, and which of them do so in one run.
//!
//! Targets join a group when they agree on everything that changes what Cargo builds or when it
//! may build it, apart from the packages they name: folder, command wrapper, variables, steps,
//! manifest, output folder, profile and target kinds. A target that names no packages, sets
//! features or runs documentation tests alone keeps its own build. The group is the declared set,
//! not the selected one, so the features Cargo picks never follow a run's selection.
//!
//! A run that selects two or more targets of a group builds the whole group once. A run that
//! selects one builds it alone unless `[rust] one-target = "group"`.
//!
//! The targets of a run that write one output folder fund each other's builds with their threads,
//! because a target waits while another builds in the same output folder: Cargo builds one folder
//! at a time. Each build then takes the threads of the targets that wait for it, as the folder's
//! ledger in [`super::funded`] shows them.

use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::{Config, Run, RunKind, RustGroup, RustTest};
use sha2::{Digest, Sha256};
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
    for (names, group) in chosen {
        for name in names {
            if let Some(RunKind::Rust(test)) = planned.runs.get_mut(&name).map(|run| &mut run.kind)
            {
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
    let mut groups: Vec<(&Run, RustGroup)> = Vec::new();
    for (name, run) in &config.runs {
        let RunKind::Rust(test) = &run.kind else {
            continue;
        };
        if !groupable(test) {
            continue;
        }
        if let Some((_, group)) = groups.iter_mut().find(|(first, _)| agree(first, run)) {
            group.members.push(name.clone());
            for package in &test.build.packages {
                if !group.packages.contains(package) {
                    group.packages.push(package.clone());
                }
            }
        } else {
            let group = RustGroup {
                members: vec![name.clone()],
                packages: test.build.packages.clone(),
                targets: test.build.targets.clone(),
            };
            groups.push((run, group));
        }
    }
    groups
        .into_iter()
        .map(|(_, group)| group)
        .filter(|group| group.members.len() >= 2)
        .collect()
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
/// from [`together`]. A target that `meets` the run's other targets in the run's own folder, where
/// their builds can wait for each other, pools every build by its output folder. A target that
/// runs apart pools only its group's one build. `None` for a target of another runner, one that
/// runs documentation tests alone, or one apart from the run and outside every group.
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
/// every setting that chooses it: folder, command wrapper, variables, manifest, output folder and
/// profile. `None` for a target of another runner, or one that runs documentation tests alone,
/// which builds no tests of its own.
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
    field(&(run.env.len() as u64).to_le_bytes());
    for (name, value) in &run.env {
        field(name.as_bytes());
        field(value.as_bytes());
    }
    Some(fastgate_base::hex::encode(&digest.finalize()[..16]))
}

fn groupable(test: &RustTest) -> bool {
    !test.doc_only
        && !test.build.packages.is_empty()
        && test.build.features.is_empty()
        && test.build.group.is_none()
}

/// Whether two Rust runs build the same way apart from their packages.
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
        && x.build.targets == y.build.targets
}

#[cfg(test)]
mod tests;
