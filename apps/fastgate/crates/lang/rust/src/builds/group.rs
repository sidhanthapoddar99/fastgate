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

use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::{Config, Run, RunKind, RustGroup, RustTest};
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
