//! Which packages of a target's list a change runs.

use super::{Graph, Selects};
use crate::cargo::ChangedPath;
use fastgate_workspace::config::RustScope;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// No real folder, so the paths stay as they are.
const ROOT: &str = "/nowhere/workspace";

fn package(name: &str, source: Option<&str>) -> Value {
    let folder = format!("{ROOT}/{name}");
    json!({
        "id": format!("{name}-id"), "name": name, "version": "0.1.0", "source": source,
        "manifest_path": format!("{folder}/Cargo.toml"), "dependencies": [],
        "targets": [
            { "src_path": format!("{folder}/src/lib.rs"), "name": name, "kind": ["lib"] },
            { "src_path": format!("{folder}/tests/it.rs"), "name": "it", "kind": ["test"] },
        ],
    })
}

/// `high` is built from `low`, and `apart` from nothing. `outside` is from the registry.
fn graph(changed: &[&str]) -> Graph {
    let names = ["apart", "high", "low"];
    let mut packages: Vec<Value> = names.iter().map(|name| package(name, None)).collect();
    packages.push(package("outside", Some("registry+x")));
    let node = |name: &str, on: &[&str]| json!({ "id": format!("{name}-id"), "dependencies": on });
    let inventory = json!({
        "workspace_root": ROOT, "target_directory": null, "build_directory": null,
        "workspace_members": names.map(|name| format!("{name}-id")),
        "workspace_default_members": ["apart-id"], "packages": packages,
        "resolve": { "nodes": [
            node("apart", &[]), node("high", &["low-id"]), node("low", &["outside-id"]),
            node("outside", &[]),
        ] },
    });
    let change = |name| ChangedPath {
        name,
        absolute: Path::new(ROOT).join(name),
    };
    let changes: Vec<_> = changed.iter().map(|name| change(*name)).collect();
    let inventory = serde_json::from_value(inventory).expect("an inventory");
    Graph::new(inventory, &manifest(), &changes, true).expect("a graph")
}

fn manifest() -> PathBuf {
    Path::new(ROOT).join("Cargo.toml")
}

/// What a target that names `packages` runs when `changed` changed and `other` of it counts for
/// other targets only, or `None` for the whole target.
fn run(packages: &[&str], changed: &[&str], other: &[&str]) -> Option<String> {
    let packages: Vec<String> = packages.iter().map(|name| (*name).to_owned()).collect();
    let scope = graph(changed).scope(Selects {
        manifest: &manifest(),
        packages: &packages,
        counts: &|path| !other.contains(&path),
    });
    scope.map(|scope| match scope {
        RustScope::Packages(packages) => packages.join(" "),
        RustScope::Integration { package, test } => format!("{package}/{test}"),
    })
}

#[test]
fn narrowing_walks_consumers_for_sources_only() {
    let graph = graph(&["low/src/lib.rs"]);
    let sources = graph.sources.as_ref().expect("resolved sources");
    let reached = &sources.built_with[&Path::new(ROOT).join("low")];
    assert!(reached.contains(&Path::new(ROOT).join("high")));
    assert!(graph.reached.is_empty(), "also walked consumers for Clippy");
}

#[test]
fn a_change_cuts_the_list_down_to_what_cargo_builds_with_it() {
    let (all, low) = (&["low", "high", "apart"][..], "low/src/lib.rs");
    let (high, apart) = ("high/src/lib.rs", "apart/src/lib.rs");
    for (packages, changed, other, runs) in [
        (all, &[low][..], &[][..], Some("low high")),
        (all, &[high, apart], &[], Some("high apart")),
        (all, &["high/src/new.rs"], &[], Some("high")),
        // The list as it is needs no other name, and a package beyond it never comes in.
        (all, &[low, apart], &[], None),
        (&["low", "apart"], &[low], &[], Some("low")),
        (&["low@0.1.0", "apart"], &[low], &[], Some("low@0.1.0")),
        (all, &["high/tests/it.rs"], &[], Some("high/it")),
        (all, &["high/tests/it.rs", apart], &[], Some("high apart")),
        (&["low", "apart"], &["high/tests/it.rs"], &[], None),
        // A source that counts and reaches none of the list, known to Cargo or not.
        (&["high", "apart"], &[apart, "tool.rs"], &[], None),
        (&["low", "apart"], &[low, high], &[], None),
        (
            &["low", "apart"],
            &[low, high, "tool.rs"],
            &[high, "tool.rs"],
            Some("low"),
        ),
        // Only Cargo can say what a pattern takes, and a package beyond the workspace is no part.
        (&["l*", "apart"], &[apart], &[], None),
        (&["outside", "apart"], &[apart], &[], None),
        // Without a list, the packages that Cargo takes by default.
        (&[], &[apart], &[], Some("apart")),
        (&[], &[low], &[], None),
    ] {
        let found = run(packages, changed, other);
        assert_eq!(found.as_deref(), runs, "{packages:?} after {changed:?}");
    }
}

/// The packages that were not green run beside what the change reaches, and alone without one.
#[test]
fn what_was_not_green_joins_what_the_change_reaches() {
    let whole = |packages: &[&str], known: Option<&[&str]>, names: &[&str]| {
        let own = |names: &[&str]| -> Vec<String> { names.iter().map(|&it| it.into()).collect() };
        let packages = own(packages);
        let target = Selects {
            manifest: &manifest(),
            packages: &packages,
            counts: &|_| false,
        };
        let known = known.map(|known| RustScope::Packages(own(known)));
        let names = own(names).into_iter().collect();
        let scope = graph(&[]).scope_with_packages(target, known.as_ref(), &names)?;
        Some(scope.packages().join(" "))
    };
    let all = &["low", "high", "apart"][..];
    for (packages, known, names, runs) in [
        (all, None, &["high"][..], Some("high")),
        (all, Some(&["low"][..]), &["high"], Some("low high")),
        (all, Some(&["high"]), &["high"], Some("high")),
        (all, Some(&["low", "apart"]), &["high"], None),
        // Nobody can say what a package that is gone was red for.
        (all, Some(&["low"]), &["gone"], None),
        (&["low@0.1.0", "high"], None, &["low"], Some("low@0.1.0")),
        (&[], None, &["apart"], Some("apart")),
        (&[], None, &["low"], None),
    ] {
        let ran = whole(packages, known, names);
        assert_eq!(ran.as_deref(), runs, "{packages:?} {known:?} {names:?}");
    }
}
