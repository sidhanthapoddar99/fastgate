use super::*;

/// `core` and `app` take the default kinds, and the others name theirs.
const GUESTS: &str = "
  app: { packages: [app] }
  core: { packages: [core] }
  core-it: { packages: [core], programs: [it] }
  core-lib: { packages: [core], programs: [lib] }
  other-it: { packages: [other], programs: [it] }
  wide-it: { packages: [core, other], programs: [it] }
";

fn guests(group: &RustGroup) -> Vec<&str> {
    group
        .guests
        .iter()
        .map(|share| share.name.as_str())
        .collect()
}

/// The group `name` builds with in a run of `selection`, where a run of one group builds as `one`
/// says.
fn planned(one: OneTarget, selection: &[&str], name: &str) -> Option<RustGroup> {
    let mut project = project(GUESTS);
    project.config.rust.one_target = one;
    let planned = loaded_for_run(&project, &groups(selection));
    group_of(&planned.config, &format!("all.{name}")).cloned()
}

#[test]
fn a_target_whose_packages_the_default_kinds_test_is_a_guest_of_their_group() {
    let declared = declared(&project(GUESTS).config);
    let [host, named] = declared.as_slice() else {
        panic!("two groups: {declared:?}");
    };
    assert_eq!(host.members, groups(&["app", "core"]));
    assert_eq!(host.packages, names(&["app", "core"]));
    assert!(host.targets.is_default());
    assert_eq!(guests(host), groups(&["core-it", "core-lib"]));
    assert_eq!(named.members, groups(&["other-it", "wide-it"]));
    assert!(named.guests.is_empty());
}

/// A guest plans the group in every run, so each run makes the keys of both builds. It takes part in
/// the group's build beside a member alone, on the member's own terms: with one member that
/// runs, only a folder that holds the build already saves compiling the others' packages.
#[test]
fn a_guest_builds_with_the_members_beside_one_and_alone_in_every_other_run() {
    use OneTarget::{Alone, Auto, Group};
    let as_guest = |member: &RustGroup| RustGroup {
        guest: true,
        ..member.clone()
    };
    for (one, selection, only_held) in [
        (Auto, &["core", "core-it"][..], true),
        (Group, &["core", "core-it"], false),
        (Auto, &["app", "core", "core-it"], false),
        (Alone, &["app", "core", "core-it"], false),
    ] {
        let member = planned(one, selection, "core").expect("the group");
        assert_eq!((member.only_held, member.guest), (only_held, false));
        assert_eq!(member.either(), only_held);
        assert_eq!(guests(&member), ["all.core-it"]);
        let beside = planned(one, selection, "core-it").expect("the group");
        assert_eq!(
            beside,
            as_guest(&member),
            "one build: {one:?} {selection:?}"
        );
    }
    assert_eq!(planned(Alone, &["core", "core-it"], "core"), None);
    assert_eq!(planned(Alone, &["core", "core-it"], "core-it"), None);
    let without: [&[&str]; 3] = [
        &["core-it"],
        &["core-it", "core-lib"],
        &["core-it", "other-it"],
    ];
    for selection in without {
        for one in [Auto, Group] {
            let planned = planned(one, selection, "core-it").expect("the group");
            assert!(planned.guest && planned.guests.is_empty(), "{selection:?}");
        }
        assert_eq!(planned(Alone, selection, "core-it"), None);
    }
}

/// One package has one set of features in a call, so a guest asks for the members' features of it.
#[test]
fn a_target_that_asks_other_features_than_the_members_is_no_guest() {
    let tests = "
  plain: { packages: [plain] }
  plain-with-x: { packages: [plain], features: [x], programs: [lib] }
  y1: { packages: ['y'], features: ['y'] }
  y1-too: { packages: ['y'], features: ['y/y'], programs: [lib] }
  y1-without: { packages: ['y'], programs: [lib] }
";
    let declared = declared(&project(tests).config);
    assert_eq!(guests(&declared[0]), ["all.y1-too"], "{declared:?}");
    let others = groups(&["plain-with-x", "y1-without"]);
    assert_eq!(declared[1].members, others);
}

/// One member is enough, whether the guest names all of its packages or a part of them.
#[test]
fn a_group_of_one_member_takes_guests() {
    for packages in ["[core]", "[app, core]"] {
        let tests = format!(
            "
  host: {{ packages: {packages} }}
  core-it: {{ packages: [core], programs: [it] }}
  core-lib: {{ packages: [core], programs: [lib] }}
"
        );
        let project = project(&tests);
        let [group] = &declared(&project.config)[..] else {
            panic!("one group: {packages}");
        };
        let beside = groups(&["core-it", "core-lib"]);
        assert_eq!(guests(group), beside);
        let every = groups(&["host", "core-it", "core-lib"]);
        let planned = loaded_for_run(&project, &every);
        for name in &every {
            let group = group_of(&planned.config, name).expect("the group");
            assert_eq!(guests(group), beside, "{name}");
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
