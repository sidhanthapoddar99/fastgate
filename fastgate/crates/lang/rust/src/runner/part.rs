//! A run that asks for a part of a target: what the whole target declares, and what a part without a
//! test says.

use super::{Planned, RustRunner, cargo, harness, pool};
use crate::metadata::runner::Package;
use fastgate_run::contract::{Executed, Filter, Listing, RunCtx};
use fastgate_workspace::config::{RustBuild, RustShare};
use std::collections::BTreeSet;
use std::path::Path;

/// What `target` declares, when the run asks for a part of that.
pub(super) fn declared<'b>(build: &'b RustBuild, target: &str) -> Option<&'b RustShare> {
    let group = build.group.as_ref()?;
    let mut shares = group.shares.iter().chain(&group.guests);
    let share = shares.find(|share| share.name == target)?;
    (share.packages != build.packages || share.targets != build.targets).then_some(share)
}

/// `found`, marked `Untested` only when the narrowed part has no test while another package of the
/// whole target does. A multi-package group with no test anywhere stays red, matching a whole run.
#[allow(clippy::too_many_arguments)]
pub(super) fn reached(
    runner: &RustRunner<'_>,
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    member: &pool::slots::Member,
    planned: &Planned<'_>,
    libdir: &Path,
    mut found: Executed,
) -> fastgate_diag::Result<Executed> {
    let none = matches!(&found.inventory, Listing::Cases(cases) if cases.is_empty());
    let build = &runner.settings.build;
    if !none {
        return Ok(found);
    }
    let Some(share) = declared(build, ctx.target) else {
        // A list of only some packages cannot show that the workspace has no tests.
        if let Some(end) = &mut found.end {
            let members = &planned.metadata.workspace_members;
            end.no_cases &= !members.is_empty()
                && planned.metadata.picked(ctx, build, planned.deadline)?.len() == members.len();
        }
        return Ok(found);
    };
    if let Some(end) = &mut found.end {
        end.no_cases = false;
    }
    if whole_has_tests(runner, ctx, filter, member, planned, libdir, share)? {
        found.inventory = Listing::Untested(build.packages.clone());
    }
    Ok(found)
}

fn whole_has_tests(
    runner: &RustRunner<'_>,
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    member: &pool::slots::Member,
    planned: &Planned<'_>,
    libdir: &Path,
    share: &RustShare,
) -> fastgate_diag::Result<bool> {
    let whole_build = RustBuild {
        packages: share.packages.clone(),
        targets: share.targets.clone(),
        group: None,
        ..runner.settings.build.clone()
    };
    let whole = planned
        .metadata
        .picked(ctx, &whole_build, planned.deadline)?;
    let own: BTreeSet<&String> = match &planned.own {
        Some(own) => own.iter().collect(),
        None => BTreeSet::new(),
    };
    let others: Vec<&Package> = whole
        .into_iter()
        .filter(|(id, _)| !own.contains(id))
        .map(|(_, pkg)| pkg)
        .collect();
    if others.is_empty() {
        return Ok(false);
    }
    if others
        .iter()
        .any(|pkg| package_likely_has_tests(pkg, planned.automatic_docs))
    {
        return Ok(true);
    }
    // No obvious test attribute found in the remaining packages; ask Cargo directly so custom
    // test macros stay green while a truly empty group stays red.
    let mut other_build = whole_build;
    if other_build.features.is_empty() {
        other_build.packages = others.iter().map(|pkg| pkg.name.clone()).collect();
    }
    let cargo::BuiltTarget { build, .. } =
        cargo::build(ctx, &other_build, planned, libdir, runner.funding.as_ref())?;
    let cargo::Build::Ready { binaries, .. } = build else {
        return Ok(false);
    };
    let runtime = cargo::runtime(ctx, planned)?;
    let binaries = super::native::configured(binaries, &runtime, planned.width);
    let choice = runner.choice(filter, ctx.left_out);
    let inventory = harness::discover(
        ctx,
        &binaries,
        choice,
        (planned.width, member),
        planned.deadline,
    )?;
    Ok(!inventory.cases.is_empty())
}

fn package_likely_has_tests(pkg: &Package, automatic_docs: bool) -> bool {
    let Some(dir) = pkg.manifest_path.parent() else {
        return false;
    };
    let has_doctests = automatic_docs && pkg.targets.iter().any(|t| t.doctest);
    scan_dir(dir, has_doctests)
}

fn scan_dir(dir: &Path, check_docs: bool) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            if name != "target"
                && !name.to_string_lossy().starts_with('.')
                && scan_dir(&path, check_docs)
            {
                return true;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && source_has_test(&path, check_docs)
        {
            return true;
        }
    }
    false
}

fn source_has_test(path: &Path, check_docs: bool) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("///") || trimmed.starts_with("//!") {
            if check_docs && trimmed.contains("```") {
                return true;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        if trimmed.contains("#[test]") || trimmed.contains("::test]") || trimmed.contains("::test(")
        {
            return true;
        }
    }
    false
}
