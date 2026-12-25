use super::*;
use crate::declared::Stamps;

// The target triple is one of a key's parts, so the pinned bytes are those of this one platform.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod verdict_key_bytes_do_not_move;

/// An empty project folder and the results store of that project in a home of its own. Only the
/// prune test, which runs on Linux, reads `home` and `project`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct Fixture {
    pub root: tempfile::TempDir,
    _temp: tempfile::TempDir,
    pub home: Home,
    pub project: ProjectId,
    pub store: Results,
}

impl Fixture {
    pub(crate) fn new() -> Self {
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

pub(super) fn counts() -> PassCounts {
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
pub(super) fn attempt(store: &Results, root: &Path, key: &VerdictKey) -> Attempt {
    look_up(store, root, key).0
}

fn look_up(store: &Results, root: &Path, key: &VerdictKey) -> (Attempt, Lookup<VerdictPass>) {
    let passes = store.passes(root, "a look");
    let found = passes.look_up(key, Within::Project, &Stamps::default(), SampleRate(0));
    found.into_attempt().unwrap()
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

/// The run graph answers by the work alone, so a part that is left out there is a wrong green.
#[test]
fn each_part_of_a_key_makes_another_work_in_the_run_graph() {
    let fixture = Fixture::new();
    let (store, root) = (&fixture.store, fixture.root.path());
    let config = root.join("config");
    std::fs::write(&config, "a").unwrap();
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let run = KeyedRun {
        action: &["test:rust".into()],
        settings: b"{}",
        environment: &[("A".into(), "1".into())],
        configs: &[config],
        facts: &[("image".into(), "sha256:abc".into())],
        ..Default::default()
    };
    let key = store.verdict_key(scope, "t", run);
    let work = |key: &VerdictKey| store.graph_work(false, key, key).print();
    let own = work(&key);
    assert!(key.parts.len() > 5, "{:?}", key.parts.keys());
    for name in key.parts.keys() {
        let (mut other, mut without) = (key.clone(), key.clone());
        other.parts.insert(name.clone(), "another".to_owned());
        without.parts.remove(name);
        assert!(work(&other) != own && work(&without) != own, "{name}");
    }
    let mut other = key.clone();
    other.target = "u".to_owned();
    assert_ne!(work(&other), own);
    assert_ne!(store.graph_work(true, &key, &key).print(), own, "a check");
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
