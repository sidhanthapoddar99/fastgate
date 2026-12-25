mod guests;

use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
use std::path::Path;

/// `alpha` to `featured` agree on their build, and the other two don't.
const GROUPS: &str = "
  alpha: { packages: [alpha] }
  beta: { packages: [beta, alpha] }
  gamma: { packages: [gamma] }
  featured: { packages: [delta], features: [extra] }
  elsewhere: { packages: [epsilon], build-type: release }
  solo: { packages: [zeta], build-type: release, root: nested }
";

/// A project whose boundary `all` has these `groups` of tests, each a line of its file.
fn project(groups: &str) -> Loaded {
    let dir = tempfile::tempdir().expect("project");
    project_in(dir.path(), groups)
}

fn project_in(dir: &Path, groups: &str) -> Loaded {
    std::fs::create_dir(dir.join("nested")).expect("nested folder");
    let boundary = format!(
        "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n{groups}"
    );
    test_project::write(dir, &[("boundaries/all.yaml", &boundary)]);
    load(&LoadOptions::files_only(Find::Upward(dir.into()))).expect("loads")
}

fn group_of<'a>(config: &'a Config, name: &str) -> Option<&'a RustGroup> {
    match &config.runs[name].kind {
        RunKind::Rust(test) => test.build.group.as_deref(),
        _ => None,
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

/// The full names of these groups of the boundary `all`.
fn groups(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| format!("all.{name}")).collect()
}

/// The selected members of each group that builds at once.
fn together(config: &Config, selection: &[String]) -> Vec<Vec<String>> {
    let chosen = chosen(config, selection).into_iter();
    chosen.map(|(members, _)| members).collect()
}

#[test]
fn groups_that_agree_form_one_declared_build_with_every_package_once() {
    let declared = declared(&project(GROUPS).config);
    assert_eq!(declared.len(), 1, "{declared:?}");
    let members = groups(&["alpha", "beta", "featured", "gamma"]);
    assert_eq!(declared[0].members, members);
    assert_eq!(
        declared[0].packages,
        names(&["alpha", "beta", "delta", "gamma"])
    );
    assert_eq!(declared[0].features, names(&["delta/extra"]));
    let shares: Vec<&str> = declared[0].shares.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(shares, members);
}

#[test]
fn two_selected_members_build_the_whole_declared_group() {
    let project = project(GROUPS);
    let planned = &loaded_for_run(&project, &groups(&["alpha", "beta"])).config;
    let group = group_of(planned, "all.alpha").expect("alpha builds with its group");
    assert_eq!(group.packages, names(&["alpha", "beta", "delta", "gamma"]));
    assert_eq!(group.features, names(&["delta/extra"]));
    assert_eq!(group_of(planned, "all.beta"), Some(group));
    assert_eq!(
        group_of(planned, "all.gamma"),
        None,
        "gamma is not selected"
    );
    assert_eq!(group_of(planned, "all.featured"), None);
}

#[test]
fn a_target_that_no_other_agrees_with_builds_alone() {
    let project = project(GROUPS);
    let planned = loaded_for_run(&project, &groups(&["solo"]));
    assert!(matches!(planned, Cow::Borrowed(_)));
    assert_eq!(group_of(&planned.config, "all.solo"), None);
}

#[test]
fn one_member_goes_by_what_its_build_folder_holds() {
    let project = project(GROUPS);
    let one = loaded_for_run(&project, &groups(&["alpha"]));
    let built = group_of(&one.config, "all.alpha").expect("the whole group");
    assert_eq!(built.packages, names(&["alpha", "beta", "delta", "gamma"]));
    assert!(built.only_held);
    let two = loaded_for_run(&project, &groups(&["alpha", "beta"]));
    let group = group_of(&two.config, "all.alpha").expect("the group");
    assert!(!group.only_held);
}

#[test]
fn together_names_the_selected_members_of_each_group_that_builds_at_once() {
    let declared = project(GROUPS).config;
    assert_eq!(
        together(&declared, &groups(&["alpha", "gamma", "featured"])),
        [groups(&["alpha", "featured", "gamma"])]
    );
}

/// A group with features joins only where `package/feature` keeps each feature in its own package.
#[test]
fn a_featured_target_joins_when_its_features_can_be_named_by_its_package() {
    let tests = "
  plain: { packages: [plain] }
  spelled: { packages: [mu], features: [mu/x, 'y z,w'] }
  pair: { packages: [eta, theta], features: [x] }
  versioned: { packages: ['iota@0.1.0'], features: [x] }
  foreign: { packages: [kappa], features: [dep/x] }
  implicit: { packages: [lambda], features: ['dep:x'] }
  weak: { packages: [nu], features: ['nu/dep?/x'] }
";
    let declared = declared(&project(tests).config);
    assert_eq!(declared.len(), 1, "{declared:?}");
    assert_eq!(declared[0].members, groups(&["plain", "spelled"]));
    let features = names(&["mu/x", "mu/y", "mu/z", "mu/w"]);
    assert_eq!(declared[0].features, features);
    assert!(declared[0].shares[0].features.is_empty());
}

/// Groups that name their programs share one call with every kind any of them names; one that
/// takes Cargo's default kinds builds only with others that do.
#[test]
fn named_kinds_merge_and_default_kinds_stay_apart() {
    let tests = "
  lib-only: { packages: [nu], programs: [lib] }
  lib-tests: { packages: [xi], programs: [lib, named] }
  bins: { packages: [omicron], programs: [bins, named, other], features: [x] }
  default-one: { packages: [pi] }
  default-two: { packages: [rho] }
";
    let declared = declared(&project(tests).config);
    assert_eq!(declared.len(), 2, "{declared:?}");
    let with = |member: &str| {
        let member = format!("all.{member}");
        let mut declared = declared.iter();
        declared.find(|group| group.members.contains(&member))
    };
    let named = with("lib-only").expect("the named kinds' group");
    assert_eq!(named.members, groups(&["bins", "lib-only", "lib-tests"]));
    assert_eq!(
        named.targets,
        RustTargets {
            lib: true,
            bins: true,
            tests: false,
            named: names(&["named", "other"]),
        }
    );
    assert_eq!(named.features, names(&["omicron/x"]));
    let mut shares = named.shares.iter();
    let lib_only = shares.find(|s| s.name == "all.lib-only").unwrap();
    assert!(lib_only.targets.lib && !lib_only.targets.bins && lib_only.targets.named.is_empty());
    let default = with("default-one").expect("the default kinds' group");
    assert_eq!(default.members, groups(&["default-one", "default-two"]));
    assert!(default.targets.is_default());
}

/// One call builds a package once, with every feature any member asks of it, so a group with
/// features joins only where every other member that names its package asks the same ones of it.
#[test]
fn a_featured_target_builds_alone_where_another_member_asks_other_features_of_its_package() {
    let tests = "
  a-with-x: { packages: [a], features: [x] }
  a-plain: { packages: [a] }
  b-with-y: { packages: [b], features: ['y'] }
  b-also-y: { packages: [b], features: [b/y, 'y'] }
  c-and-d: { packages: [c, d] }
  d-with-z: { packages: [d], features: [z] }
";
    let declared = declared(&project(tests).config);
    assert_eq!(declared.len(), 1, "{declared:?}");
    assert_eq!(
        declared[0].members,
        groups(&["a-plain", "b-also-y", "b-with-y", "c-and-d"])
    );
    assert_eq!(declared[0].features, names(&["b/y"]));
}

/// A package named by `name@version` is that name's package; one named by a URL or a path could
/// be any package, so no group with features joins its build.
#[test]
fn a_featured_target_builds_alone_beside_a_package_only_cargo_can_name() {
    let versioned = "
  e-with-x: { packages: [e], features: [x] }
  f-with-x: { packages: [f], features: [x] }
  e-versioned: { packages: ['e@0.1.0'] }
";
    let by_path = "
  g-with-x: { packages: [g], features: [x] }
  h: { packages: [h] }
  somewhere: { packages: ['path+file:///w/somewhere#0.1.0'] }
";
    for (tests, members) in [
        (versioned, ["e-versioned", "f-with-x"]),
        (by_path, ["h", "somewhere"]),
    ] {
        let declared = declared(&project(tests).config);
        assert_eq!(declared.len(), 1, "{declared:?}");
        assert_eq!(declared[0].members, groups(&members));
    }
}

#[test]
fn runs_lock_one_folder_only_when_all_of_them_build_there() {
    let folder = |more: &str| {
        let dir = tempfile::tempdir().expect("project");
        let groups = format!("  one: {{ packages: [one] }}\n  two: {{ packages: [two]{more} }}\n");
        let loaded = project_in(dir.path(), &groups);
        let manifest = "[workspace]\n";
        std::fs::write(dir.path().join("Cargo.toml"), manifest).expect("manifest");
        let runs: Vec<_> = loaded.config.runs.values().collect();
        crate::builds::locked_folder(&loaded.root, &runs)
    };
    let name = folder("").expect("one folder");
    assert!(name.contains("/target/debug"), "{name}");
    for other in [", build-type: release", ", target-dir: other"] {
        assert_eq!(folder(other), None, "{other}");
    }
}

#[test]
fn targets_with_different_recipes_do_not_group() {
    let dir = tempfile::tempdir().expect("project");
    let root = dir.path();
    let put = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
    put(
        ".fastgate/recipes/gen.yaml",
        "run: ['true']\nreads: [Cargo.toml]\nwrites: [out]\n",
    );
    put(
        ".fastgate/boundaries/rust.yaml",
        "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  a: { packages: [a], programs: [lib], recipes: [gen] }\n  \
         b: { packages: [b], programs: [lib], recipes: [gen] }\n  \
         c: { packages: [c], programs: [lib] }\n",
    );
    put(
        "Cargo.toml",
        "[workspace]\nmembers = ['a', 'b', 'c']\nresolver = '3'\n",
    );
    for name in ["a", "b", "c"] {
        put(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname = '{name}'\nversion = '0.0.0'\nedition = '2024'\n"),
        );
        put(&format!("{name}/src/lib.rs"), "");
    }
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loads");
    let groups = declared(&loaded.config);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].members, names(&["rust.a", "rust.b"]));
    assert_eq!(
        together(&loaded.config, &names(&["rust.a", "rust.b", "rust.c"])),
        [names(&["rust.a", "rust.b"])]
    );
}
