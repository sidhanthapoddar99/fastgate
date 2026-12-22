use super::plan::{Kind, Left, Plan, Sources};
use super::{Done, Entries, refusal, remove, text};
use fastgate_store::{Home, Located, locate_from};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A person's folders for one test: their home, a program folder and a runtime folder.
struct Account {
    _dir: tempfile::TempDir,
    root: PathBuf,
    user: PathBuf,
    program: PathBuf,
}

impl Account {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().canonicalize().expect("canonical");
        let user = root.join("user");
        std::fs::create_dir_all(user.join(".local/bin")).expect("user home");
        let program = user.join(".local/bin/fastgate");
        std::fs::write(&program, "program").expect("program");
        Self {
            _dir: dir,
            root,
            user,
            program,
        }
    }

    /// The homes the store finds with `FASTGATE_HOME` set to `variable`, and the default one too
    /// when it names another, as the command gathers them.
    fn homes(&self, variable: Option<&Path>) -> Vec<Located> {
        let user = Some(self.user.clone().into_os_string());
        let selected = locate_from(variable.map(|v| v.as_os_str().to_owned()), user.clone());
        let mut homes = vec![selected.expect("selected home")];
        if variable.is_some() {
            homes.push(locate_from(None, user).expect("default home"));
        }
        homes
    }

    fn sources(&self, variable: Option<&Path>) -> Sources {
        Sources {
            homes: self.homes(variable),
            user_home: Some(self.user.clone()),
            queue: Some(self.user.join(".fastgate/queue")),
            scratch: vec![
                self.root.join("runtime/fastgate"),
                self.root.join("tmp/fastgate-tools-1"),
            ],
            tmpfs: Some(self.root.join("shm/.fastgate-1")),
            program: Some(self.program.clone()),
            path: Some(OsString::from(self.user.join(".local/bin"))),
            drop_in: Some(self.root.join("etc/60-fastgate-io-accounting.conf")),
            containers: |_| Ok(Vec::new()),
        }
    }
}

fn open_home(path: &Path) -> Home {
    let located = Located {
        path: path.to_path_buf(),
        source: fastgate_store::Source::Variable,
    };
    Home::open(&located).expect("home")
}

fn kinds(plan: &Plan) -> Vec<(Kind, PathBuf)> {
    plan.items
        .iter()
        .map(|i| (i.kind, i.path.clone()))
        .collect()
}

#[test]
fn the_default_home_goes_whole_with_the_queue_and_scratch_and_the_program_last() {
    let a = Account::new();
    let home = open_home(&a.user.join(".fastgate"));
    std::fs::write(home.root().join("cache/record"), vec![7u8; 9000]).expect("record");
    std::fs::create_dir_all(a.user.join(".fastgate/queue/v5")).expect("queue");
    std::fs::create_dir_all(a.root.join("runtime/fastgate/scratch")).expect("scratch");

    let plan = Plan::find(&a.sources(None), false).expect("plan");

    assert_eq!(
        kinds(&plan),
        [
            (Kind::Home, home.root().to_path_buf()),
            (Kind::Scratch, a.root.join("runtime/fastgate")),
            (Kind::Program, a.program.clone()),
        ],
        "the queue goes with the default home that holds it, listed once; a folder that is not \
         there is not listed"
    );
    assert!(plan.items[0].bytes.is_some_and(|b| b >= 9000), "{plan:?}");
    assert!(plan.left.is_empty(), "{:?}", plan.left);
}

#[test]
fn fastgate_home_elsewhere_adds_the_default_home_and_skips_a_folder_without_version() {
    let a = Account::new();
    let elsewhere = open_home(&a.root.join("elsewhere"));
    std::fs::create_dir(a.user.join(".fastgate")).expect("not a home yet");
    std::fs::write(a.user.join(".fastgate/fastgate.toml"), "").expect("settings");

    let plan = Plan::find(&a.sources(Some(&a.root.join("elsewhere"))), false).expect("plan");

    assert_eq!(plan.items[0].kind, Kind::Home);
    assert_eq!(plan.items[0].path, elsewhere.root());
    assert!(
        !plan
            .items
            .iter()
            .any(|i| i.path == a.user.join(".fastgate"))
    );
    assert!(plan.left.contains(&Left {
        what: a.user.join(".fastgate").display().to_string(),
        why: "it holds no VERSION file, so it is not a fastgate home".into(),
    }));

    let both = open_home(&a.user.join(".fastgate"));
    let plan = Plan::find(&a.sources(Some(&a.root.join("elsewhere"))), false).expect("plan");
    let homes: Vec<_> = plan.items.iter().filter(|i| i.kind == Kind::Home).collect();
    assert_eq!(homes.len(), 2, "{plan:?}");
    assert_eq!(homes[1].path, both.root());
}

#[test]
fn a_default_folder_that_holds_only_the_queue_goes_as_the_queue() {
    let a = Account::new();
    let elsewhere = open_home(&a.root.join("elsewhere"));
    std::fs::create_dir_all(a.user.join(".fastgate/queue/v5")).expect("queue");

    let plan = Plan::find(&a.sources(Some(&a.root.join("elsewhere"))), false).expect("plan");

    assert_eq!(
        kinds(&plan)[..2],
        [
            (Kind::Home, elsewhere.root().to_path_buf()),
            (Kind::Queue, a.user.join(".fastgate")),
        ],
        "{plan:?}"
    );
    assert!(plan.left.is_empty(), "{:?}", plan.left);
}

#[test]
fn keep_cache_keeps_the_cache_and_version_and_lists_every_other_entry() {
    let a = Account::new();
    let home = open_home(&a.user.join(".fastgate"));
    std::fs::write(home.root().join("fastgate.toml"), "").expect("settings");

    let plan = Plan::find(&a.sources(None), true).expect("plan");

    let entries: Vec<_> = plan
        .items
        .iter()
        .filter(|i| i.kind == Kind::HomeEntry)
        .map(|i| {
            i.path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(entries.contains(&"fastgate.toml".to_owned()), "{entries:?}");
    assert!(entries.contains(&"runs".to_owned()), "{entries:?}");
    assert!(!entries.contains(&"cache".to_owned()), "{entries:?}");
    assert!(!entries.contains(&"VERSION".to_owned()), "{entries:?}");
    assert!(!plan.items.iter().any(|i| i.kind == Kind::Home));
    assert!(
        plan.left
            .iter()
            .any(|l| l.what == home.root().join("cache").display().to_string())
    );
}

#[test]
fn a_home_that_holds_the_user_home_is_never_listed() {
    let a = Account::new();
    let wide = open_home(&a.root.join("wide"));
    let mut sources = a.sources(Some(&a.root.join("wide")));
    sources.user_home = Some(wide.root().join("person"));
    std::fs::create_dir(wide.root().join("person")).expect("person");
    let plan = Plan::find(&sources, false).expect("plan");
    assert!(
        !plan.items.iter().any(|i| i.path == wide.root()),
        "{plan:?}"
    );
    assert!(plan.left.contains(&Left {
        what: wide.root().display().to_string(),
        why: "it holds your home folder, so it is not removed".into(),
    }));
}

#[test]
fn a_folder_inside_another_item_is_listed_once() {
    let a = Account::new();
    let mut sources = a.sources(None);
    sources.queue = Some(a.root.join("runtime/fastgate/queue"));
    std::fs::create_dir_all(a.root.join("runtime/fastgate/queue")).expect("queue");
    let plan = Plan::find(&sources, false).expect("plan");
    assert_eq!(
        kinds(&plan),
        [
            (Kind::Scratch, a.root.join("runtime/fastgate")),
            (Kind::Program, a.program.clone()),
        ]
    );
}

#[test]
fn what_stays_is_named_with_how_to_remove_it() {
    let a = Account::new();
    open_home(&a.user.join(".fastgate"));
    let other = a.root.join("other");
    std::fs::create_dir(&other).expect("other");
    std::fs::write(other.join("fastgate"), "another").expect("another copy");
    std::fs::create_dir(a.root.join("etc")).expect("etc");
    std::fs::write(a.root.join("etc/60-fastgate-io-accounting.conf"), "").expect("drop-in");
    let mut sources = a.sources(None);
    sources.path = std::env::join_paths([a.user.join(".local/bin"), other.clone()]).ok();
    sources.containers = |_| Ok(vec!["fastgate-pg-a".to_owned()]);

    let plan = Plan::find(&sources, false).expect("plan");

    let what: Vec<_> = plan.left.iter().map(|l| l.what.as_str()).collect();
    let copy = other.join("fastgate").display().to_string();
    let drop_in = a.root.join("etc/60-fastgate-io-accounting.conf");
    let drop_in = drop_in.display().to_string();
    assert_eq!(what, ["fastgate-pg-a", copy.as_str(), drop_in.as_str()]);
    assert!(plan.left[0].why.contains("docker rm -f fastgate-pg-a"));

    sources.containers = |_| {
        Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::db::NO_DOCKER,
            "docker is not on PATH",
        )
        .boxed())
    };
    let plan = Plan::find(&sources, false).expect("plan");
    assert!(
        plan.left[0].why.contains("docker is not on PATH"),
        "{:?}",
        plan.left
    );
}

#[test]
fn a_failed_removal_keeps_the_program_and_says_what_failed() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let a = Account::new();
    let locked = a.root.join("locked");
    std::fs::create_dir_all(locked.join("runtime/fastgate")).expect("scratch");
    let mut sources = a.sources(None);
    sources.scratch = vec![locked.join("runtime/fastgate")];
    let mut plan = Plan::find(&sources, false).expect("plan");
    std::fs::set_permissions(
        locked.join("runtime"),
        std::fs::Permissions::from_mode(0o500),
    )
    .expect("lock");

    let faults = remove(&mut plan);

    std::fs::set_permissions(
        locked.join("runtime"),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("unlock");
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].code.id, "FG1026");
    assert!(
        a.program.exists(),
        "the program stays so uninstall can run again"
    );
    assert!(plan.items.iter().all(|i| !i.removed));
    let shown = text(&plan, Done::Incomplete, Entries::default());
    assert!(shown.contains("not removed"), "{shown}");
}

#[test]
fn a_removal_takes_every_item_and_leaves_the_project_files() {
    let a = Account::new();
    open_home(&a.user.join(".fastgate"));
    let project = a.user.join("project");
    std::fs::create_dir_all(project.join(".fastgate/boundaries")).expect("project");
    fastgate_workspace::config::migrate::write_test_project(project.join("fastgate.toml"), "")
        .expect("config");
    let mut plan = Plan::find(&a.sources(None), false).expect("plan");

    assert!(remove(&mut plan).is_empty());

    assert!(plan.items.iter().all(|i| i.removed && !i.path.exists()));
    assert!(!a.program.exists());
    assert!(project.join("fastgate.toml").exists());
    assert!(project.join(".fastgate/boundaries").exists());
    let shown = text(&plan, Done::Removed, Entries::default());
    assert!(shown.contains("fastgate is uninstalled."), "{shown}");
    assert!(shown.contains("fastgate.toml and .fastgate/"), "{shown}");
}

/// Without the queue's record nothing stops a kept service, so it keeps uninstall from removing
/// anything. `fastgate queue` lists no such service, so the answer names what does.
#[test]
fn a_kept_service_refuses_by_the_command_that_releases_it() {
    let held = |runs, kept_services| Entries {
        runs,
        kept_services,
    };
    assert_eq!(refusal(held(0, 0)), None);
    let kept = refusal(held(0, 3)).expect("a refusal");
    assert!(kept.contains("3 services") && kept.contains("`fastgate resources gc`"));
    assert!(!kept.contains("fastgate queue"), "{kept}");
    let run = refusal(held(1, 3)).expect("a refusal");
    assert!(run.contains("`fastgate queue`"), "{run}");
}
