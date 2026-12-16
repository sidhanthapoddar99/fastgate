use super::*;
use crate::declared::Stamps;
use crate::input::{InputKind, declared_input};
use std::fs;

mod disabled;
// The target triple is one of a key's parts, so the pinned bytes are those of this one platform.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod verdict_key_bytes_do_not_move;

/// An empty project folder and the results store of that project in a home of its own. Only the
/// prune test, which runs on Linux, reads `home` and `project`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) struct Fixture {
    pub root: tempfile::TempDir,
    _temp: tempfile::TempDir,
    pub home: Home,
    pub project: ProjectId,
    pub store: Results,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self::in_home(|_| {})
    }

    fn in_home(prepare: impl FnOnce(&Home)) -> Self {
        let temp = crate::test_temp::tempdir();
        let home = Home::fixture(temp.path());
        prepare(&home);
        let project = ProjectId::explicit("ordinary-tests").unwrap();
        Self {
            root: crate::test_temp::tempdir(),
            _temp: temp,
            store: Results::open_verdict(&home, &project).unwrap(),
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

#[test]
fn input_warning_is_claimed_once_per_physical_checkout() {
    let fixture = Fixture::new();
    let root = fixture.root.path();
    let other = tempfile::tempdir().unwrap();
    assert!(fixture.store.claim_input_warning(root));
    assert!(!fixture.store.claim_input_warning(&root.join(".")));
    assert!(fixture.store.claim_input_warning(other.path()));
    assert!(!fixture.store.claim_input_warning(other.path()));
}

/// The attempt a lookup binds, whatever it decided.
fn attempt(store: &Results, root: &Path, target: &str, key: &VerdictKey) -> Attempt {
    let (attempt, _) = store
        .lookup_verdict(root, target, key, &Stamps::default(), SampleRate(0))
        .into_attempt()
        .unwrap();
    attempt
}

#[test]
fn verdict_keys_bind_the_shared_git_directory_and_the_projects_place_in_it() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let key = |root, common_git_dir, project_prefix| {
        store
            .verdict_key(
                VerdictScope {
                    root,
                    common_git_dir,
                    project_prefix,
                },
                "t",
                KeyedRun::default(),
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
    let store = &fixture.store;
    let root = fixture.root.path();
    let git = root.join(".git");
    let similar = OsString::from(format!("{}-outside/bin", root.display()));
    let operand = |root: &Path, project_prefix: &str, path: &OsStr| {
        let scope = VerdictScope {
            root,
            common_git_dir: &git,
            project_prefix,
        };
        let run = KeyedRun {
            action: &[path.to_owned()],
            ..Default::default()
        };
        store.verdict_key(scope, "t", run).selector
    };
    let key = |project_prefix, path: &OsStr| operand(root, project_prefix, path);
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
    let under = |root: &Path, path: &Path| operand(root, "web/", path.as_os_str());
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
fn settings_enter_their_own_part() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let root = fixture.root.path();
    let git = root.join(".git");
    let scope = VerdictScope {
        root,
        common_git_dir: &git,
        project_prefix: "",
    };
    let key = |settings: &[u8]| {
        let run = KeyedRun {
            action: &["test:rust".into()],
            settings,
            ..Default::default()
        };
        store.verdict_key(scope, "t", run)
    };
    let key_a = key(b"{\"build\":{}}");
    let key_b = key(b"{\"build\":{\"profile\":{\"debug\":0}}}");
    assert_ne!(key_a.selector, key_b.selector);
    assert_eq!(key_a.parts["action"], key_b.parts["action"]);
    assert_ne!(key_a.parts["settings"], key_b.parts["settings"]);
}

#[test]
fn a_pass_a_power_cut_tore_is_no_pass() {
    let fixture = Fixture::new();
    let store = &fixture.store;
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
    let run = KeyedRun {
        inputs: &inputs,
        ..Default::default()
    };
    let key = store.verdict_key(scope, "t", run);
    let remember = || {
        let pass = VerdictPass {
            origin: "first".into(),
            counts: counts(),
            cases: store.verdict_cases(["case"]),
        };
        let attempt = attempt(store, root, "t", &key);
        store
            .remember_verdict(root, &attempt, &key, pass, vec![stamp.clone()])
            .unwrap();
    };
    let hit = || {
        let (_, found) = store
            .lookup_verdict(root, "t", &key, &Stamps::default(), SampleRate(0))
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

/// The notice that a host cannot watch omitted reads shows on a checkout's first run, once for all
/// its workers and later runs, and again for another checkout.
#[test]
fn the_watch_notice_shows_once_per_checkout() {
    let fixture = Fixture::new();
    let root = fixture.root.path();
    assert!(fixture.store.first_watch_notice(root));
    assert!(!fixture.store.first_watch_notice(root));
    let later = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    assert!(!later.first_watch_notice(root));
    let other = crate::test_temp::tempdir();
    assert!(later.first_watch_notice(other.path()));
}
