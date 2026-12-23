use super::*;

/// `core` and `app` take the default kinds, and the others name theirs.
const GUESTS: &str = r#"
[target.app]
boundary = "workspace"
packages = ["app"]
[target.core]
boundary = "workspace"
packages = ["core"]
[target.core-it]
boundary = "workspace"
packages = ["core"]
test = ["it"]
[target.core-lib]
boundary = "workspace"
packages = ["core"]
lib = true
[target.other-it]
boundary = "workspace"
packages = ["other"]
test = ["it"]
[target.wide-it]
boundary = "workspace"
packages = ["core", "other"]
test = ["it"]
"#;

fn guests(group: &RustGroup) -> Vec<&str> {
    group
        .guests
        .iter()
        .map(|share| share.name.as_str())
        .collect()
}

/// The group `name` builds with in a run of `selection`.
fn planned(rust: &str, selection: &[&str], name: &str) -> Option<RustGroup> {
    let project = loaded(rust, GUESTS);
    let planned = loaded_for_run(&project, &names(selection));
    group_of(&planned.config, name).cloned()
}

#[test]
fn a_target_whose_packages_the_default_kinds_test_is_a_guest_of_their_group() {
    let groups = declared(&loaded("", GUESTS).config);
    let [host, named] = groups.as_slice() else {
        panic!("two groups: {groups:?}");
    };
    assert_eq!(host.members, names(&["app", "core"]));
    assert_eq!(host.packages, names(&["app", "core"]));
    assert!(host.targets.is_default());
    assert_eq!(guests(host), ["core-it", "core-lib"]);
    assert_eq!(named.members, names(&["other-it", "wide-it"]));
    assert!(named.guests.is_empty());
}

/// A guest plans the group in every run, so each run makes the keys of both builds. It takes part in
/// the group's build beside a member alone, on the member's own terms: with one member that
/// runs, only a folder that holds the build already saves compiling the others' packages.
#[test]
fn a_guest_builds_with_the_members_beside_one_and_alone_in_every_other_run() {
    let alone = "[rust]\none-target = \"alone\"\n";
    let group = "[rust]\none-target = \"group\"\n";
    let as_guest = |member: &RustGroup| RustGroup {
        guest: true,
        ..member.clone()
    };
    for (rust, selection, only_held) in [
        ("", &["core", "core-it"][..], true),
        (group, &["core", "core-it"], false),
        ("", &["app", "core", "core-it"], false),
        (alone, &["app", "core", "core-it"], false),
    ] {
        let member = planned(rust, selection, "core").expect("the group");
        assert_eq!((member.only_held, member.guest), (only_held, false));
        assert_eq!(member.either(), only_held);
        assert_eq!(guests(&member), ["core-it"]);
        let beside = planned(rust, selection, "core-it").expect("the group");
        assert_eq!(beside, as_guest(&member), "one build: {rust} {selection:?}");
    }
    assert_eq!(planned(alone, &["core", "core-it"], "core"), None);
    assert_eq!(planned(alone, &["core", "core-it"], "core-it"), None);
    let without: [&[&str]; 3] = [
        &["core-it"],
        &["core-it", "core-lib"],
        &["core-it", "other-it"],
    ];
    for selection in without {
        for rust in ["", group] {
            let planned = planned(rust, selection, "core-it").expect("the group");
            assert!(planned.guest && planned.guests.is_empty(), "{selection:?}");
        }
        assert_eq!(planned(alone, selection, "core-it"), None);
    }
}

/// One package has one set of features in a call, so a guest asks for the members' features of it.
#[test]
fn a_target_that_asks_other_features_than_the_members_is_no_guest() {
    let targets = r#"
[target.plain]
boundary = "workspace"
packages = ["plain"]
[target.plain-with-x]
boundary = "workspace"
packages = ["plain"]
features = ["x"]
lib = true
[target.y]
boundary = "workspace"
packages = ["y"]
features = ["y"]
[target.y-too]
boundary = "workspace"
packages = ["y"]
features = ["y/y"]
lib = true
[target.y-without]
boundary = "workspace"
packages = ["y"]
lib = true
"#;
    let groups = declared(&loaded("", targets).config);
    assert_eq!(guests(&groups[0]), ["y-too"], "{groups:?}");
    assert_eq!(groups[1].members, names(&["plain-with-x", "y-without"]));
}

/// One member is enough, whether the guest names all of its packages or a part of them.
#[test]
fn a_group_of_one_member_takes_guests() {
    for packages in ["[\"core\"]", "[\"app\", \"core\"]"] {
        let targets = format!(
            r#"
[target.host]
boundary = "workspace"
packages = {packages}
[target.core-it]
boundary = "workspace"
packages = ["core"]
test = ["it"]
[target.core-lib]
boundary = "workspace"
packages = ["core"]
lib = true
"#
        );
        let project = loaded("", &targets);
        let [group] = &declared(&project.config)[..] else {
            panic!("one group: {packages}");
        };
        assert_eq!(guests(group), ["core-it", "core-lib"]);
        let every = names(&["host", "core-it", "core-lib"]);
        let planned = loaded_for_run(&project, &every);
        for name in &every {
            let group = group_of(&planned.config, name).expect("the group");
            assert_eq!(guests(group), ["core-it", "core-lib"], "{name}");
            // The group's build is the member's own, so it costs the member nothing.
            assert!(!group.only_held, "{name}");
        }
    }
}

/// A guest that waits for other steps than the members leaves their call to them.
#[test]
fn a_guest_that_waits_for_other_steps_builds_alone() {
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
[target.a-it]
boundary = "workspace"
packages = ["a"]
test = ["it"]
selection = "opt-in"
[target.all]
boundary = "workspace"
runner = "parts"
parts = ["a", "b", "a-it"]
needs = ["generate"]
"#;
    let config = loaded("", targets).config;
    let every = [names(&["a", "b"]), names(&["a-it"])];
    assert_eq!(together(&config, &names(&["all"])), every);
    let apart = chosen(&config, &names(&["all", "a-it"]));
    assert!(apart.iter().all(|(_, group)| group.guests.is_empty()));
    assert_eq!(apart[0].0, names(&["a", "b"]));
}
