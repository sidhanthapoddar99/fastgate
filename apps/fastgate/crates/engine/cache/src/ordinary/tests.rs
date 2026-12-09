use super::*;
use crate::input::{InputKind, declared_input};
use std::fs;

mod reset;

struct Fixture {
    root: tempfile::TempDir,
    _home: tempfile::TempDir,
    home: Home,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let located = fastgate_store::Located {
            path: temp.path().into(),
            source: fastgate_store::Source::Default,
        };
        let home = Home::open(&located).unwrap();
        let project = ProjectId::explicit("ordinary-tests").unwrap();
        Self {
            root,
            _home: temp,
            home,
            project,
        }
    }
}

fn counts() -> PassCounts {
    PassCounts {
        passed: 1.try_into().unwrap(),
        skipped: 0,
    }
}

/// The attempt a lookup binds, whatever it decided.
fn attempt(store: &Results, root: &Path, target: &str, key: &VerdictKey) -> Attempt {
    let (attempt, _) = store
        .lookup_verdict(root, target, key, &[], SampleRate(0))
        .into_attempt()
        .unwrap();
    attempt
}

#[test]
fn sampled_verdict_agreement_is_bound_to_its_generation_and_target() {
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let git = root.join(".git");
    let scope = VerdictScope {
        root,
        common_git_dir: &git,
        project_prefix: "",
    };
    let input = root.join("one");
    fs::write(&input, "evidence").unwrap();
    let stamp = declared_input(root, input, InputKind::NativeContent).unwrap();
    let mut selectors = Vec::new();
    for (target, action) in [("t", "one"), ("t", "two"), ("other", "one")] {
        let key = store.verdict_key(
            scope,
            target,
            &[action.into()],
            &[],
            &[],
            &[stamp.clone().relative_to(root)],
        );
        store
            .remember_verdict(
                root,
                &attempt(&store, root, target, &key),
                &key,
                VerdictPass {
                    origin: "first".into(),
                    counts: counts(),
                    cases: store.verdict_cases(["case"]),
                },
                vec![stamp.clone()],
                stamp.clone(),
            )
            .unwrap();
        selectors.push(key);
    }
    let (attempt, Lookup::Sample(pass)) = store
        .lookup_verdict(
            root,
            "t",
            &selectors[0],
            &[stamp.relative_to(root)],
            SampleRate(10_000),
        )
        .into_attempt()
        .unwrap()
    else {
        panic!("a verified pass must be sampled")
    };
    assert_eq!(pass.origin, "first");
    assert!(store.confirm_verdict(&attempt));
    assert!(
        store
            .disable_verdict(&attempt, "the sampled run disagreed")
            .unwrap()
    );
    assert!(!store.confirm_verdict(&attempt));
    assert!(!store.entry(&selectors[0].selector).exists());
    assert!(!store.entry(&selectors[1].selector).exists());
    assert!(store.entry(&selectors[2].selector).exists());
}

#[test]
fn verdict_keys_bind_the_shared_git_directory_and_the_projects_place_in_it() {
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let key = |root, common_git_dir, project_prefix| {
        store
            .verdict_key(
                VerdictScope {
                    root,
                    common_git_dir,
                    project_prefix,
                },
                "t",
                &[],
                &[],
                &[],
                &[],
            )
            .selector
    };
    let root = fixture.root.path();
    let repo = root.join(".git");
    let other = root.join("unrelated/.git");
    let linked = root.join("linked");
    let original = key(root, &repo, "app/");
    assert_eq!(original, key(&linked, &repo, "app/"));
    assert_ne!(original, key(root, &other, "app/"));
    assert_ne!(original, key(root, &repo, "other/"));
}

#[test]
fn sibling_project_namespaces_and_external_path_operands_are_distinct() {
    use std::ffi::{OsStr, OsString};
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let git = root.join(".git");
    let similar = OsString::from(format!("{}-outside/bin", root.display()));
    let key = |project_prefix, path: &OsStr| {
        let scope = VerdictScope {
            root,
            common_git_dir: &git,
            project_prefix,
        };
        store
            .verdict_key(scope, "t", &[path.to_owned()], &[], &[], &[])
            .selector
    };
    assert_ne!(key("web/", &similar), key("api/", &similar));
    assert_ne!(
        key("web/", &similar),
        key("web/", root.join("bin").as_os_str())
    );

    // Two checkouts of one repository: the root's own spelling is replaced, so a path under it
    // keys alike in both, while a sibling that only starts with the root's name keeps its
    // literal spelling and keys apart.
    let checkouts = tempfile::tempdir().unwrap();
    let (a, b) = (checkouts.path().join("a"), checkouts.path().join("b"));
    let under = |root: &Path, path: &Path| {
        let scope = VerdictScope {
            root,
            common_git_dir: &git,
            project_prefix: "web/",
        };
        store
            .verdict_key(scope, "t", &[path.as_os_str().to_owned()], &[], &[], &[])
            .selector
    };
    let outside = |root: &Path| PathBuf::from(format!("{}-outside/bin", root.display()));
    assert_eq!(under(&a, &a.join("bin")), under(&b, &b.join("bin")));
    assert_ne!(under(&a, &outside(&a)), under(&b, &outside(&b)));
}

#[test]
fn enabling_requires_a_new_verdict_for_the_target() {
    use crate::maintenance::{Enable, enable, record_disable};

    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let git = root.join(".git");
    let scope = VerdictScope {
        root,
        common_git_dir: &git,
        project_prefix: "",
    };
    let input = root.join("one");
    fs::write(&input, "evidence").unwrap();
    let stamp = declared_input(root, input, InputKind::NativeContent).unwrap();
    let inputs = [stamp.clone().relative_to(root)];
    let key = store.verdict_key(scope, "t", &[], &[], &[], &inputs);
    let lookup = || {
        store
            .lookup_verdict(root, "t", &key, &inputs, SampleRate(0))
            .into_attempt()
            .unwrap()
            .1
    };
    let save = |origin: &str| {
        store
            .remember_verdict(
                root,
                &attempt(&store, root, "t", &key),
                &key,
                VerdictPass {
                    origin: origin.into(),
                    counts: counts(),
                    cases: store.verdict_cases(["case"]),
                },
                vec![stamp.clone()],
                stamp.clone(),
            )
            .unwrap();
    };

    save("disputed");
    assert!(matches!(lookup(), Lookup::Hit(pass) if pass.origin == "disputed"));
    record_disable(&store.disabled("t"), Some("t"), "sampled verdict disagreed").unwrap();
    assert!(matches!(
        enable(&fixture.home, &fixture.project, "t").unwrap(),
        Enable::Cleared { .. }
    ));
    assert!(matches!(lookup(), Lookup::Miss(_)));
    save("fresh");
    assert!(matches!(lookup(), Lookup::Hit(pass) if pass.origin == "fresh"));
}
