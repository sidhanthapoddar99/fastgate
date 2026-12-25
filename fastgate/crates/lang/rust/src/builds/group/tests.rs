mod guests;

use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::path::Path;

const BOUNDARY: &str = r#"
[boundary.workspace]
paths = ["**"]
runner = "rust"
"#;

const TARGETS: &str = r#"
[target.alpha]
boundary = "workspace"
packages = ["alpha"]
[target.beta]
boundary = "workspace"
packages = ["beta", "alpha"]
[target.gamma]
boundary = "workspace"
packages = ["gamma"]
[target.featured]
boundary = "workspace"
packages = ["delta"]
features = ["extra"]
[target.unnamed]
boundary = "workspace"
[target.elsewhere]
boundary = "workspace"
packages = ["epsilon"]
profile = "release"
[target.solo]
boundary = "workspace"
packages = ["zeta"]
profile = "release"
cwd = "nested"
"#;

fn loaded(rust: &str, targets: &str) -> Loaded {
    let dir = tempfile::tempdir().expect("project");
    loaded_in(dir.path(), rust, targets)
}

fn loaded_in(dir: &Path, rust: &str, targets: &str) -> Loaded {
    std::fs::create_dir(dir.join("nested")).expect("nested folder");
    fastgate_workspace::config::migrate::write_test_project(
        dir.join("fastgate.toml"),
        format!("{BOUNDARY}{rust}{targets}"),
    )
    .expect("config");
    load(&LoadOptions::files_only(Find::Upward(dir.into()))).expect("loads")
}

fn config(rust: &str) -> Config {
    loaded(rust, TARGETS).config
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

/// The selected members of each group that builds at once.
fn together(config: &Config, selection: &[String]) -> Vec<Vec<String>> {
    let chosen = chosen(config, selection).into_iter();
    chosen.map(|(members, _)| members).collect()
}

#[test]
fn targets_that_agree_form_one_declared_group_with_every_package_once() {
    let groups = declared(&config(""));
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(
        groups[0].members,
        names(&["alpha", "beta", "featured", "gamma"])
    );
    assert_eq!(
        groups[0].packages,
        names(&["alpha", "beta", "delta", "gamma"])
    );
    assert_eq!(groups[0].features, names(&["delta/extra"]));
    let shares: Vec<&str> = groups[0].shares.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(shares, ["alpha", "beta", "featured", "gamma"]);
}

#[test]
fn two_selected_members_build_the_whole_declared_group() {
    let project = loaded("", TARGETS);
    let planned = &loaded_for_run(&project, &names(&["alpha", "beta"])).config;
    let group = group_of(planned, "alpha").expect("alpha builds with its group");
    assert_eq!(group.packages, names(&["alpha", "beta", "delta", "gamma"]));
    assert_eq!(group.features, names(&["delta/extra"]));
    assert_eq!(group_of(planned, "beta"), Some(group));
    assert_eq!(group_of(planned, "gamma"), None, "gamma is not selected");
    assert_eq!(group_of(planned, "featured"), None);
}

#[test]
fn one_selected_member_builds_alone_or_with_its_group_where_the_mode_says_so() {
    let alone = loaded("[rust]\none-target = \"alone\"\n", TARGETS);
    for selection in [&["alpha", "solo"][..], &["alpha"]] {
        let planned = loaded_for_run(&alone, &names(selection));
        assert!(matches!(planned, Cow::Borrowed(_)), "{selection:?}");
        assert_eq!(group_of(&planned.config, "alpha"), None, "{selection:?}");
    }

    let group = loaded("[rust]\none-target = \"group\"\n", TARGETS);
    let planned = &loaded_for_run(&group, &names(&["alpha"])).config;
    let built = group_of(planned, "alpha").expect("the whole group");
    assert_eq!(built.packages, names(&["alpha", "beta", "delta", "gamma"]));
    assert!(!built.only_held);
    assert_eq!(group_of(planned, "solo"), None, "a group of one is alone");
}

#[test]
fn one_member_goes_by_what_its_build_folder_holds_unless_the_config_says() {
    let auto = loaded("", TARGETS);
    let one = loaded_for_run(&auto, &names(&["alpha"]));
    let built = group_of(&one.config, "alpha").expect("the whole group");
    assert_eq!(built.packages, names(&["alpha", "beta", "delta", "gamma"]));
    assert!(built.only_held);
    let two = loaded_for_run(&auto, &names(&["alpha", "beta"]));
    assert!(!group_of(&two.config, "alpha").expect("the group").only_held);
}

#[test]
fn build_once_off_gives_every_target_its_own_call() {
    let rust = "[rust]\nbuild-once = false\none-target = \"group\"\n";
    let project = loaded(rust, TARGETS);
    assert!(declared(&project.config).len() == 1);
    let planned = loaded_for_run(&project, &names(&["alpha", "beta", "gamma"]));
    assert!(matches!(planned, Cow::Borrowed(_)));
}

#[test]
fn the_default_settings_build_once_and_ask_the_folder_for_one_target() {
    let config = config("");
    assert!(config.rust.build_once);
    assert_eq!(config.rust.one_target, OneTarget::Auto);
}

#[test]
fn together_names_the_selected_members_of_each_group_that_builds_at_once() {
    let declared = config("");
    assert_eq!(
        together(&declared, &names(&["alpha", "gamma", "featured"])),
        [names(&["alpha", "featured", "gamma"])]
    );
    let alone = config("[rust]\none-target = \"alone\"\n");
    assert!(together(&alone, &names(&["alpha", "solo"])).is_empty());
    let one = config("[rust]\none-target = \"group\"\n");
    assert_eq!(together(&one, &names(&["alpha"])), [names(&["alpha"])]);
}

/// A featured target joins only where `package/feature` keeps each feature in its own package.
#[test]
fn a_featured_target_joins_when_its_features_can_be_named_by_its_package() {
    let targets = r#"
[target.plain]
boundary = "workspace"
packages = ["plain"]
[target.spelled]
boundary = "workspace"
packages = ["mu"]
features = ["mu/x", "y z,w"]
[target.pair]
boundary = "workspace"
packages = ["eta", "theta"]
features = ["x"]
[target.versioned]
boundary = "workspace"
packages = ["iota@0.1.0"]
features = ["x"]
[target.foreign]
boundary = "workspace"
packages = ["kappa"]
features = ["dep/x"]
[target.implicit]
boundary = "workspace"
packages = ["lambda"]
features = ["dep:x"]
[target.weak]
boundary = "workspace"
packages = ["nu"]
features = ["nu/dep?/x"]
"#;
    let groups = declared(&loaded("", targets).config);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].members, names(&["plain", "spelled"]));
    assert_eq!(groups[0].features, names(&["mu/x", "mu/y", "mu/z", "mu/w"]));
    assert!(groups[0].shares[0].features.is_empty());
}

/// Targets that name their kinds share one call with every kind any of them names; a target that
/// takes Cargo's default kinds groups only with others that do.
#[test]
fn named_kinds_merge_and_default_kinds_stay_apart() {
    let targets = r#"
[target.lib-only]
boundary = "workspace"
packages = ["nu"]
lib = true
[target.lib-tests]
boundary = "workspace"
packages = ["xi"]
lib = true
test = ["named"]
[target.bins]
boundary = "workspace"
packages = ["omicron"]
bins = true
test = ["named", "other"]
features = ["x"]
[target.default-one]
boundary = "workspace"
packages = ["pi"]
[target.default-two]
boundary = "workspace"
packages = ["rho"]
"#;
    let groups = declared(&loaded("", targets).config);
    assert_eq!(groups.len(), 2, "{groups:?}");
    let named = groups
        .iter()
        .find(|group| group.members.contains(&"lib-only".to_owned()))
        .expect("the named kinds' group");
    assert_eq!(named.members, names(&["bins", "lib-only", "lib-tests"]));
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
    let lib_only = named.shares.iter().find(|s| s.name == "lib-only").unwrap();
    assert!(lib_only.targets.lib && !lib_only.targets.bins && lib_only.targets.named.is_empty());
    let default = groups
        .iter()
        .find(|group| group.members.contains(&"default-one".to_owned()))
        .expect("the default kinds' group");
    assert_eq!(default.members, names(&["default-one", "default-two"]));
    assert!(default.targets.is_default());
}

/// One call builds a package once, with every feature any member asks of it, so a featured target
/// joins only where every other member that names its package asks the same features of it.
#[test]
fn a_featured_target_builds_alone_where_another_member_asks_other_features_of_its_package() {
    let targets = r#"
[target.a-with-x]
boundary = "workspace"
packages = ["a"]
features = ["x"]
[target.a-plain]
boundary = "workspace"
packages = ["a"]
[target.b-with-y]
boundary = "workspace"
packages = ["b"]
features = ["y"]
[target.b-also-y]
boundary = "workspace"
packages = ["b"]
features = ["b/y", "y"]
[target.c-and-d]
boundary = "workspace"
packages = ["c", "d"]
[target.d-with-z]
boundary = "workspace"
packages = ["d"]
features = ["z"]
"#;
    let groups = declared(&loaded("", targets).config);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(
        groups[0].members,
        names(&["a-plain", "b-also-y", "b-with-y", "c-and-d"])
    );
    assert_eq!(groups[0].features, names(&["b/y"]));
}

/// A package named by `name@version` is that name's package; one named by a URL or a path could
/// be any package, so no featured target joins its group.
#[test]
fn a_featured_target_builds_alone_beside_a_package_only_cargo_can_name() {
    let versioned = r#"
[target.e-with-x]
boundary = "workspace"
packages = ["e"]
features = ["x"]
[target.f-with-x]
boundary = "workspace"
packages = ["f"]
features = ["x"]
[target.e-versioned]
boundary = "workspace"
packages = ["e@0.1.0"]
"#;
    let groups = declared(&loaded("", versioned).config);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].members, names(&["e-versioned", "f-with-x"]));
    let by_path = r#"
[target.g-with-x]
boundary = "workspace"
packages = ["g"]
features = ["x"]
[target.h]
boundary = "workspace"
packages = ["h"]
[target.somewhere]
boundary = "workspace"
packages = ["path+file:///w/somewhere#0.1.0"]
"#;
    let groups = declared(&loaded("", by_path).config);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].members, names(&["h", "somewhere"]));
}

/// A part waits for its parent's steps as well as its own, so it builds only with runs that wait
/// for the same steps: a call for a run that waits for none could build it before they ran.
#[test]
fn a_part_groups_only_with_runs_that_wait_for_its_parents_steps() {
    let targets = r#"
[step.generate]
command = ["true"]
[target.a]
boundary = "workspace"
packages = ["a"]
selection = "opt-in"
[target.b]
boundary = "workspace"
packages = ["b"]
selection = "opt-in"
[target.ab]
boundary = "workspace"
runner = "parts"
parts = ["a", "b"]
needs = ["generate"]
[target.c]
boundary = "workspace"
packages = ["c"]
[target.d]
boundary = "workspace"
packages = ["d"]
"#;
    let config = loaded("", targets).config;
    let members: Vec<Vec<String>> = declared(&config)
        .into_iter()
        .map(|group| group.members)
        .collect();
    assert_eq!(members, [names(&["a", "b"]), names(&["c", "d"])]);
}

/// A part selected on its own waits for no step, though the target it is declared under does.
/// It then builds alone, not in one Cargo call with parts whose selected parent waits for a step,
/// because its call would build them before that step ran. A selection whose members all wait
/// for the same steps keeps the group.
#[test]
fn a_part_selected_on_its_own_builds_apart_from_parts_that_wait_for_a_step() {
    let targets = r#"
[step.generate]
command = ["true"]
[target.a]
boundary = "workspace"
packages = ["a"]
selection = "opt-in"
[target.b]
boundary = "workspace"
packages = ["b"]
selection = "opt-in"
[target.c]
boundary = "workspace"
packages = ["c"]
selection = "opt-in"
[target.d]
boundary = "workspace"
packages = ["d"]
selection = "opt-in"
[target.ab]
boundary = "workspace"
runner = "parts"
parts = ["a", "b"]
needs = ["generate"]
[target.cd]
boundary = "workspace"
runner = "parts"
parts = ["c", "d"]
needs = ["generate"]
"#;
    let config = loaded("", targets).config;
    assert!(together(&config, &names(&["ab", "c"])).is_empty());
    assert_eq!(
        together(&config, &names(&["ab", "cd"])),
        [names(&["a", "b", "c", "d"])]
    );
}

#[test]
fn runs_lock_one_folder_only_when_all_of_them_build_there() {
    let folder = |targets: &str| {
        let dir = tempfile::tempdir().expect("project");
        let loaded = loaded_in(dir.path(), "", targets);
        let manifest = "[workspace]\n";
        std::fs::write(dir.path().join("Cargo.toml"), manifest).expect("manifest");
        let runs: Vec<_> = loaded.config.runs.values().collect();
        crate::builds::locked_folder(&loaded.root, &runs)
    };
    let target = |name: &str, more: &str| {
        format!("[target.{name}]\nboundary = \"workspace\"\npackages = [\"{name}\"]\n{more}\n")
    };
    let (one, two) = (target("one", ""), target("two", ""));
    let name = folder(&format!("{one}{two}")).expect("one folder");
    assert!(name.contains("/target/debug"), "{name}");
    let elsewhere = ["profile = \"release\"", "target-dir = \"other\""];
    for other in elsewhere {
        let two = target("two", other);
        assert_eq!(folder(&format!("{one}{two}")), None, "{other}");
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
