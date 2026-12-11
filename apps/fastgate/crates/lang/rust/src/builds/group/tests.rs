use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load};

const TARGETS: &str = r#"
[target.alpha]
runner = "rust"
packages = ["alpha"]
[target.beta]
runner = "rust"
packages = ["beta", "alpha"]
[target.gamma]
runner = "rust"
packages = ["gamma"]
[target.featured]
runner = "rust"
packages = ["delta"]
features = ["extra"]
[target.unnamed]
runner = "rust"
[target.elsewhere]
runner = "rust"
packages = ["epsilon"]
profile = "release"
[target.solo]
runner = "rust"
packages = ["zeta"]
profile = "release"
cwd = "nested"
"#;

fn config(rust: &str) -> Config {
    let dir = tempfile::tempdir().expect("project");
    std::fs::create_dir(dir.path().join("nested")).expect("nested folder");
    std::fs::write(dir.path().join("fastgate.toml"), format!("{rust}{TARGETS}")).expect("config");
    load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
        .expect("loads")
        .config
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

#[test]
fn targets_that_agree_form_one_declared_group_with_every_package_once() {
    let groups = declared(&config(""));
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].members, names(&["alpha", "beta", "gamma"]));
    assert_eq!(groups[0].packages, names(&["alpha", "beta", "gamma"]));
}

#[test]
fn two_selected_members_build_the_whole_declared_group() {
    let config = config("");
    let planned = for_run(&config, &names(&["alpha", "beta"]));
    let group = group_of(&planned, "alpha").expect("alpha builds with its group");
    assert_eq!(group.packages, names(&["alpha", "beta", "gamma"]));
    assert_eq!(group_of(&planned, "beta"), Some(group));
    assert_eq!(group_of(&planned, "gamma"), None, "gamma is not selected");
    assert_eq!(group_of(&planned, "featured"), None);
}

#[test]
fn one_selected_member_builds_alone_unless_the_mode_is_group() {
    let alone = config("");
    let planned = for_run(&alone, &names(&["alpha", "featured"]));
    assert!(matches!(planned, Cow::Borrowed(_)));
    assert_eq!(group_of(&planned, "alpha"), None);

    let explicit = config("[rust]\none-target = \"alone\"\n");
    assert!(matches!(
        for_run(&explicit, &names(&["alpha"])),
        Cow::Borrowed(_)
    ));

    let group = config("[rust]\none-target = \"group\"\n");
    let planned = for_run(&group, &names(&["alpha"]));
    let built = group_of(&planned, "alpha").expect("the whole group");
    assert_eq!(built.packages, names(&["alpha", "beta", "gamma"]));
    assert_eq!(group_of(&planned, "solo"), None, "a group of one is alone");
}

#[test]
fn build_once_off_gives_every_target_its_own_call() {
    let config = config("[rust]\nbuild-once = false\none-target = \"group\"\n");
    assert!(declared(&config).len() == 1);
    let planned = for_run(&config, &names(&["alpha", "beta", "gamma"]));
    assert!(matches!(planned, Cow::Borrowed(_)));
}

#[test]
fn the_default_settings_build_once_and_alone_for_one_target() {
    let config = config("");
    assert!(config.rust.build_once);
    assert_eq!(config.rust.one_target, OneTarget::Alone);
}

#[test]
fn together_names_the_selected_members_of_each_group_that_builds_at_once() {
    let declared = config("");
    assert_eq!(
        together(&declared, &names(&["alpha", "gamma", "featured"])),
        [names(&["alpha", "gamma"])]
    );
    assert!(together(&declared, &names(&["alpha", "featured"])).is_empty());
    let one = config("[rust]\none-target = \"group\"\n");
    assert_eq!(together(&one, &names(&["alpha"])), [names(&["alpha"])]);
}

#[test]
fn targets_that_write_one_output_folder_share_its_key_whatever_their_packages_and_features() {
    let config = config("");
    let folder = |name: &str| output_folder(&config.runs[name]).expect("a Rust target");
    for name in ["beta", "gamma", "featured", "unnamed"] {
        assert_eq!(folder(name), folder("alpha"), "{name}");
    }
    assert_ne!(folder("elsewhere"), folder("alpha"), "another profile");
    assert_ne!(folder("solo"), folder("elsewhere"), "another folder");
}

#[test]
fn a_target_with_its_own_output_settings_gets_its_own_key() {
    let changed = config(
        r#"
[target.dir]
runner = "rust"
packages = ["alpha"]
target-dir = "elsewhere"
[target.env]
runner = "rust"
packages = ["alpha"]
env = { CARGO_TARGET_DIR = "other" }
[target.docs]
runner = "rust"
packages = ["alpha"]
doc = true
"#,
    );
    let alpha = output_folder(&changed.runs["alpha"]);
    assert!(alpha.is_some());
    assert_ne!(output_folder(&changed.runs["dir"]), alpha);
    assert_ne!(output_folder(&changed.runs["env"]), alpha);
    assert_eq!(
        output_folder(&changed.runs["docs"]),
        None,
        "a doctest-only target builds no tests of its own"
    );
}

#[test]
fn a_target_that_meets_the_run_pools_by_folder_and_one_apart_only_by_its_group() {
    let config = config("");
    let groups = together(&config, &names(&["alpha", "beta", "featured"]));
    let folder = output_folder(&config.runs["alpha"]).expect("a Rust target");
    for name in ["alpha", "featured"] {
        assert_eq!(
            pool(&config, &groups, name, true),
            Some(BuildPool::Folder(folder.clone())),
            "{name}"
        );
    }
    assert_eq!(
        pool(&config, &groups, "beta", false),
        Some(BuildPool::Group(0))
    );
    assert_eq!(pool(&config, &groups, "featured", false), None);
    assert_eq!(pool(&config, &groups, "missing", true), None);
}
