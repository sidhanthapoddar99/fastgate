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

/// A guest beside one member asks for no more than each of them did alone.
#[test]
fn a_member_and_a_guest_take_the_whole_build_only_where_the_folder_holds_it() {
    let one_each = planned("", &["core", "core-it"], "core-it").expect("the group");
    assert!(one_each.only_held);
    assert_eq!(one_each.selected, names(&["core", "core-it"]));
    assert_eq!(planned("", &["core", "core-it"], "core"), Some(one_each));
    let two_members = planned("", &["app", "core", "core-it"], "core-it").expect("the group");
    assert!(!two_members.only_held);
    let two_guests = planned("", &["core-it", "core-lib"], "core-it").expect("the group");
    assert!(!two_guests.only_held);
    let alone = "[rust]\none-target = \"alone\"\n";
    assert_eq!(planned(alone, &["core", "core-it"], "core-it"), None);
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

/// The one member's own build is the whole build then, so both take it in every run of the member.
#[test]
fn one_member_hosts_a_guest_of_a_part_of_its_packages() {
    let targets = r#"
[target.both]
boundary = "workspace"
packages = ["app", "core"]
[target.core-it]
boundary = "workspace"
packages = ["core"]
test = ["it"]
"#;
    let project = loaded("", targets);
    let run = |selection: &[&str]| {
        let planned = loaded_for_run(&project, &names(selection));
        group_of(&planned.config, "both").cloned()
    };
    for selection in [&["both"][..], &["both", "core-it"]] {
        assert!(
            !run(selection).expect("the group").only_held,
            "{selection:?}"
        );
    }
    let same = targets.replace("[\"app\", \"core\"]", "[\"core\"]");
    let groups = declared(&loaded("", &same).config);
    assert!(groups.is_empty(), "the same packages alone: {groups:?}");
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
    let every = [names(&["a", "b", "a-it"])];
    assert_eq!(together(&config, &names(&["all"])), every);
    let apart = together(&config, &names(&["all", "a-it"]));
    assert_eq!(apart, [names(&["a", "b"])]);
}
