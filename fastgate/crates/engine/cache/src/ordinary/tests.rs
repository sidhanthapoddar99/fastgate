use super::*;
use crate::declared::Listing;
use crate::input::{InputKind, declared_input};
use std::fs;

mod disabled;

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
        .lookup_verdict(root, target, key, &[], &Listing::default(), SampleRate(0))
        .into_attempt()
        .unwrap();
    attempt
}

#[test]
fn sampled_verdict_agreement_is_bound_to_its_target() {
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
                Some(stamp.clone()),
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
            &Listing::default(),
            SampleRate(10_000),
        )
        .into_attempt()
        .unwrap()
    else {
        panic!("a verified pass must be sampled")
    };
    assert_eq!(pass.origin, "first");
    assert!(store.confirm_verdict(&attempt));
    store
        .disable_verdict(&attempt, "the sampled run disagreed")
        .unwrap();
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
    // One checkout naming the other's folder names a path outside itself.
    assert_ne!(under(&a, &b.join("bin")), under(&a, &a.join("bin")));
    // Inside a word the root is found only where a path starts: after an option's `=` or a
    // list's `:`, never inside another path that happens to contain it.
    let spelled = |root: &Path, text: String| under(root, Path::new(&text));
    let both = |text: &dyn Fn(&Path) -> String| (spelled(&a, text(&a)), spelled(&b, text(&b)));
    let (x, y) = both(&|root| format!("--dir={}/bin", root.display()));
    assert_eq!(x, y);
    let (x, y) = both(&|root| format!("/usr/bin:{}/bin", root.display()));
    assert_eq!(x, y);
    let (x, y) = both(&|root| format!("/mnt{}/bin", root.display()));
    assert_ne!(x, y);
}

#[test]
fn settings_enters_its_own_part_and_coexists_with_v4_receipts() {
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let git = root.join(".git");
    let scope = VerdictScope {
        root,
        common_git_dir: &git,
        project_prefix: "",
    };
    let input = root.join("src.rs");
    fs::write(&input, "fn main() {}").unwrap();
    let stamp = declared_input(root, input, InputKind::NativeContent).unwrap();
    let rel = stamp.clone().relative_to(root);

    let key_a = store.verdict_key_with(
        scope,
        "t",
        KeyedRun {
            action: &["test:rust".into()],
            settings: b"fastgate-settings\x001\0{\"build\":{},\"run\":{\"timeout_ms\":3600000},\"schema\":1}",
            environment: &[],
            configs: &[],
            inputs: std::slice::from_ref(&rel),
            facts: &[],
        },
    );
    let key_b = store.verdict_key_with(
        scope,
        "t",
        KeyedRun {
            action: &["test:rust".into()],
            settings: b"fastgate-settings\x001\0{\"build\":{\"profile\":{\"debug\":0}},\"run\":{\"timeout_ms\":3600000},\"schema\":1}",
            environment: &[],
            configs: &[],
            inputs: std::slice::from_ref(&rel),
            facts: &[],
        },
    );
    assert_ne!(key_a.selector, key_b.selector);
    assert_eq!(key_a.parts["action"], key_b.parts["action"]);
    assert_ne!(key_a.parts["settings"], key_b.parts["settings"]);

    // Store a v5 pass under key_a and a synthetic v4 receipt in the same ordinary-v2 store;
    // both stay readable without colliding.
    store
        .remember_verdict(
            root,
            &attempt(&store, root, "t", &key_a),
            &key_a,
            VerdictPass {
                origin: "v5-run".into(),
                counts: counts(),
                cases: store.verdict_cases(["c1"]),
            },
            vec![stamp.clone()],
            None,
        )
        .unwrap();
    let mut v4_key = key_a.clone();
    v4_key.selector = "a".repeat(64);
    store
        .remember_verdict(
            root,
            &attempt(&store, root, "t", &v4_key),
            &v4_key,
            VerdictPass {
                origin: "v4-run".into(),
                counts: counts(),
                cases: store.verdict_cases(["c1"]),
            },
            vec![stamp],
            None,
        )
        .unwrap();

    let (_, hit_v5) = store
        .lookup_verdict(
            root,
            "t",
            &key_a,
            std::slice::from_ref(&rel),
            &Listing::default(),
            SampleRate(0),
        )
        .into_attempt()
        .unwrap();
    assert!(matches!(hit_v5, Lookup::Hit(p) if p.origin == "v5-run"));
    let (_, hit_v4) = store
        .lookup_verdict(
            root,
            "t",
            &v4_key,
            std::slice::from_ref(&rel),
            &Listing::default(),
            SampleRate(0),
        )
        .into_attempt()
        .unwrap();
    assert!(matches!(hit_v4, Lookup::Hit(p) if p.origin == "v4-run"));
    let (_, miss_b) = store
        .lookup_verdict(
            root,
            "t",
            &key_b,
            std::slice::from_ref(&rel),
            &Listing::default(),
            SampleRate(0),
        )
        .into_attempt()
        .unwrap();
    assert!(matches!(miss_b, Lookup::Miss(_)));
}

#[test]
fn a_pass_a_power_cut_tore_is_no_pass() {
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let input = root.join("one");
    fs::write(&input, "evidence").unwrap();
    let stamp = declared_input(root, input, InputKind::NativeContent).unwrap();
    let inputs = [stamp.clone().relative_to(root)];
    let scope = VerdictScope {
        root,
        common_git_dir: &root.join(".git"),
        project_prefix: "",
    };
    let key = store.verdict_key(scope, "t", &["one".into()], &[], &[], &inputs);
    let remember = || {
        let pass = VerdictPass {
            origin: "first".into(),
            counts: counts(),
            cases: store.verdict_cases(["case"]),
        };
        let attempt = attempt(&store, root, "t", &key);
        store
            .remember_verdict(root, &attempt, &key, pass, vec![stamp.clone()], None)
            .unwrap();
    };
    let hit = || {
        let (_, found) = store
            .lookup_verdict(root, "t", &key, &inputs, &Listing::default(), SampleRate(0))
            .into_attempt()
            .unwrap();
        matches!(found, Lookup::Hit(_))
    };
    remember();
    assert!(hit());
    let path = store.entry(&key.selector);
    let whole = fs::read(&path).unwrap();
    let mut other_run = whole.clone();
    let at = other_run
        .windows(5)
        .position(|w| w == b"first")
        .expect("the origin");
    other_run[at..at + 5].copy_from_slice(b"other");
    for torn in [
        &whole[..0],
        &whole[..whole.len() / 2],
        &whole[sealed::HEAD..],
        &vec![0; whole.len()],
        &other_run,
    ] {
        fs::write(&path, torn).unwrap();
        assert!(!hit(), "{} bytes", torn.len());
    }
    remember();
    assert!(hit());
}
