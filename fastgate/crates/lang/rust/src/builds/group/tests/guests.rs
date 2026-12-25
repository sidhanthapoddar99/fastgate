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

/// The group `name` builds with in a run of `selection`.
fn planned(selection: &[&str], name: &str) -> Option<RustGroup> {
    let project = project(GUESTS);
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
    let as_guest = |member: &RustGroup| RustGroup {
        guest: true,
        ..member.clone()
    };
    for (selection, only_held) in [
        (&["core", "core-it"][..], true),
        (&["app", "core", "core-it"], false),
    ] {
        let member = planned(selection, "core").expect("the group");
        assert_eq!((member.only_held, member.guest), (only_held, false));
        assert_eq!(member.either(), only_held);
        assert_eq!(guests(&member), ["all.core-it"]);
        let beside = planned(selection, "core-it").expect("the group");
        assert_eq!(beside, as_guest(&member), "one build: {selection:?}");
    }
    let without: [&[&str]; 3] = [
        &["core-it"],
        &["core-it", "core-lib"],
        &["core-it", "other-it"],
    ];
    for selection in without {
        let planned = planned(selection, "core-it").expect("the group");
        assert!(planned.guest && planned.guests.is_empty(), "{selection:?}");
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
