//! The packages that a Rust target was not green in, for a run that builds those again beside what a
//! change reaches. One red package does not start the whole target with each later edit.

use super::catalog::Catalog;
use super::graph::Selects;
use super::scope::{Scopes, automatic_scope};
use fastgate_workspace::config::{Config, Loaded, Run, RustScope};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a run may build some packages of `run` alone.
pub fn may_narrow(config: &Config, name: &str, run: &Run) -> bool {
    automatic_scope(config, name, run).is_some()
}

/// Adds to the scope of each target in `packages` those that it was not green in. A target without a
/// scope runs these alone. One with a package that Cargo does not know there runs whole.
pub fn with_not_green(
    loaded: &Loaded,
    packages: &BTreeMap<&str, &BTreeSet<String>>,
    scopes: &mut Scopes,
) {
    let mut catalog = Catalog::new(&loaded.root, Vec::new(), false);
    for (&name, packages) in packages {
        let known = scopes.remove(name);
        let scope = scope(loaded, &mut catalog, name, (known.as_ref(), packages));
        scopes.extend(scope.map(|scope| (name.to_owned(), scope)));
    }
}

fn scope(
    loaded: &Loaded,
    catalog: &mut Catalog<'_>,
    name: &str,
    (known, packages): (Option<&RustScope>, &BTreeSet<String>),
) -> Option<RustScope> {
    let (build, from) = automatic_scope(&loaded.config, name, loaded.config.runs.get(name)?)?;
    let defaults = build.packages.is_empty();
    let (graph, manifest) = catalog.for_manifest(&build.manifest_declared, from, defaults);
    let target = Selects {
        manifest: &manifest,
        packages: &build.packages,
        counts: &|_| false,
    };
    graph?.scope_with_packages(target, known, packages)
}
