//! Compare the coordinator's batch with each worker's own single-target
//! lookup. Package visibility must depend on the consumer, not its peers.
use super::*;
use crate::verdict_cache::preparation::{Evidence, Seal};

fn consumers() -> Checkout {
    let mut checkout = Checkout::new(vec!["native".into(), "web".into()], |_| "seed");
    // These are input lookups only. Give the scripts a local interpreter
    // path even on hosts where the shell is not installed.
    let bin = checkout.dir.path().join("bin");
    let program = |name: &str| bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::hard_link(program("rustc"), program("sh")).unwrap();
    let root = &checkout.loaded.root;
    checkout.write(
        "fastgate.toml",
        "[step.build]\ncommand=['sh','prepare']\ninputs=['seed']\n",
    );
    checkout.write("prepare", "cat seed > \"$FASTGATE_RUN_DIR/data\"\n");
    checkout.write(".fastgate/boundaries/web-src.toml", "paths=['web/**']\n[target.web]\nrunner='command'\ncommand=['sh','web/run']\nneeds=['build']\n");
    checkout.write(".fastgate/boundaries/native-src.toml", "paths=['native/**']\n[target.native]\nrunner='rust'\npackages=['native']\nneeds=['build']\n");
    checkout.write(
        "web/run",
        "tool=cat\n\"$tool\" web/node_modules/pkg/package.json\n",
    );
    checkout.write(".gitignore", "node_modules/\ntarget/\n.venv/\n");
    checkout.write(".fastignore", "logs\n!/logs/\n/logs/*\n!/logs/.gitignore\n");
    for dir in ["web/node_modules/pkg", "logs", "target/debug"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    checkout.write("logs/.gitignore", "*\n!.gitignore\n");
    checkout.write(
        "web/node_modules/pkg/package.json",
        r#"{"version":"1.0.0"}"#,
    );
    checkout.write("target/.rustc_info.json", "{}");
    checkout.write("target/debug/app.d", "dep");
    super::super::tests::committed_checkout(root);
    checkout.loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    checkout
}

#[test]
fn coordinator_and_workers_agree_on_untouched_inputs_with_and_without_packages() {
    compare(|_| {}, None);
}

#[test]
fn coordinator_and_workers_agree_after_cargo_rewrites_private_dep_info() {
    compare(|c| c.write("target/debug/app.d", "dep"), None);
}

#[test]
fn coordinator_and_workers_agree_after_a_temporary_ignored_folder() {
    compare(
        |c| {
            let scratch = c.loaded.root.join("logs/temporary");
            fs::create_dir(&scratch).unwrap();
            fs::remove_dir(scratch).unwrap();
        },
        None,
    );
}

#[test]
fn only_the_package_consumer_rejects_a_changed_installation() {
    let package = "web/node_modules/pkg/package.json";
    compare(
        |c| c.write(package, r#"{"version":"2.0.0"}"#),
        Some(package),
    );
}

fn compare(change: impl FnOnce(&Checkout), web_change: Option<&str>) {
    compare_in(consumers(), change, web_change);
}

/// Where the Python package lies that the venv tests change.
const PACKAGE: &str = "web/.venv/lib/python3.14/site-packages/pkg";

/// The consumers, with a Python environment that holds one installed package.
fn with_venv() -> Checkout {
    let c = consumers();
    let site = "web/.venv/lib/python3.14/site-packages";
    put(
        &c,
        "web/.venv/pyvenv.cfg",
        "include-system-site-packages = false\n",
    );
    put(&c, &format!("{PACKAGE}/__init__.py"), "VALUE = 1\n");
    put(
        &c,
        &format!("{site}/pkg-1.0.dist-info/METADATA"),
        "Name: pkg\nVersion: 1.0\n",
    );
    put(
        &c,
        &format!("{site}/pkg-1.0.dist-info/RECORD"),
        "pkg/__init__.py,,\n",
    );
    c
}

/// Each case makes its own checkout, which holds a copy of the test program, so the cases run
/// one after another to keep the run's temporary folder small.
#[test]
fn an_installed_package_folder_counts_by_its_files_not_its_caches() {
    // A program that imports the package writes bytecode beside it: no consumer stops.
    let pyc = format!("{PACKAGE}/__pycache__/__init__.cpython-314.pyc");
    compare_in(with_venv(), |c| put(c, &pyc, "bytecode"), None);
    // A file added to the package, or one rewritten in place, still stops its consumer.
    let extra = format!("{PACKAGE}/extra.py");
    compare_in(with_venv(), |c| put(c, &extra, "X = 2\n"), Some(PACKAGE));
    let init = format!("{PACKAGE}/__init__.py");
    compare_in(
        with_venv(),
        |c| put(c, &init, "VALUE = 22\n"),
        Some(PACKAGE),
    );
}

/// Writes `text` at `path`, making its folders.
fn put(c: &Checkout, path: &str, text: &str) {
    let path = c.loaded.root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn compare_in(c: Checkout, change: impl FnOnce(&Checkout), web_change: Option<&str>) {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let mut coordinator = c.run(&c.home, &dir, &languages);
    coordinator.capture_preparation();
    let jobs = c
        .asked(&c.names)
        .into_iter()
        .map(|(name, env)| (name, env, Vec::new()))
        .collect();
    coordinator.part_snapshots(jobs);
    let before = coordinator.take_preparation();
    change(&c);
    let mut evidence = Evidence::new(&dir);
    for name in c.names.iter().rev() {
        let prior = before[name].as_ref().expect("coordinator proof");
        let mut seal = Seal::default();
        evidence.attach(&mut seal, &prior.paths);
        let worker_dir = c.claim(name);
        let mut worker = c.run(&c.home, &worker_dir, &languages);
        worker.set_coordinator_snapshot(name, Some(prior.snapshot.clone()), None);
        worker.expect_preparation(name, &seal);
        let seen = worker.look_up(c.asked(std::slice::from_ref(name)), &[]);
        let current = worker.worker_revision(name).expect("worker proof");
        // What the handoff compares: the proof's digest, and the paths the coordinator's index
        // names. The steps' own check, which keeps every stamp, is not asked here.
        let mut budget = usize::MAX;
        let index = prior.paths.worker_details(&mut budget).expect("index");
        let changed = current.paths.worker_changes(&index);
        let expected = web_change.filter(|_| name == "web");
        assert_eq!(
            changed,
            (
                expected.into_iter().map(std::path::PathBuf::from).collect(),
                0
            ),
            "{name}"
        );
        if expected.is_none() {
            assert_eq!(prior.paths.digest(), current.paths.digest(), "{name}");
            assert_eq!(prior.snapshot, current.snapshot, "{name}");
        }
        let admission = worker.verify_preparation(name, seen.snapshots.get(name), &seal);
        assert_eq!(
            admission.is_ok(),
            expected.is_none(),
            "{name}: {admission:?}"
        );
    }
}

/// How the coordinator and the worker of `web` meet in [`stopped`].
struct Meeting {
    /// What the coordinator's indexes may take together.
    budget: usize,
    /// Whether the installed package changes after the coordinator's look.
    package: bool,
    /// What happens to the coordinator's folder before it writes the index, and before the
    /// worker looks.
    before: fn(&Folder),
    between: fn(&Folder),
    /// The coordinator's snapshot as the worker hears it, when not the true one.
    snapshot: Option<&'static str>,
}

impl Default for Meeting {
    fn default() -> Self {
        Self {
            budget: 32 << 20,
            package: true,
            before: |_| {},
            between: |_| {},
            snapshot: None,
        }
    }
}

/// What a consumer stopped at the handoff says, after the coordinator proved `web` and `meeting`
/// played out.
fn stopped(meeting: Meeting) -> String {
    let c = consumers();
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let mut coordinator = c.run(&c.home, &dir, &languages);
    coordinator.capture_preparation();
    let jobs = c
        .asked(&c.names)
        .into_iter()
        .map(|(n, e)| (n, e, Vec::new()))
        .collect();
    coordinator.part_snapshots(jobs);
    let before = coordinator.take_preparation();
    if meeting.package {
        c.write(
            "web/node_modules/pkg/package.json",
            r#"{"version":"2.0.0"}"#,
        );
    }
    let prior = before["web"].as_ref().expect("coordinator proof");
    let mut evidence = Evidence::with_budget(&dir, meeting.budget);
    let mut seal = Seal::default();
    (meeting.before)(&dir);
    evidence.attach(&mut seal, &prior.paths);
    (meeting.between)(&dir);
    let worker_dir = c.claim("web");
    let mut worker = c.run(&c.home, &worker_dir, &languages);
    let snapshot = meeting
        .snapshot
        .map_or_else(|| prior.snapshot.clone(), str::to_owned);
    worker.set_coordinator_snapshot("web", Some(snapshot), None);
    worker.expect_preparation("web", &seal);
    let seen = worker.look_up(c.asked(&["web".to_owned()]), &[]);
    let admission = worker.verify_preparation("web", seen.snapshots.get("web"), &seal);
    assert!(admission.is_err(), "the consumer must be stopped");
    worker.blocked_preparation("web", "build", &seal, &dir)
}

fn writable(dir: &Folder, yes: bool) {
    let mut permissions = fs::metadata(dir.path()).unwrap().permissions();
    permissions.set_readonly(!yes);
    fs::set_permissions(dir.path(), permissions).unwrap();
}

fn says(said: &str, reason: &str) {
    assert!(!said.contains("path details unavailable"), "{said}");
    assert!(said.contains(&format!("no path named: {reason}")), "{said}");
}

#[test]
fn a_stopped_consumer_names_the_changed_path_from_the_index() {
    let said = stopped(Meeting::default());
    assert!(
        said.contains("`web/node_modules/pkg/package.json`"),
        "{said}"
    );
}

/// Each meeting makes its own checkout, as above, so they run one after another.
#[test]
fn a_stopped_consumer_that_names_no_path_says_why() {
    let said = stopped(Meeting {
        budget: 0,
        ..Meeting::default()
    });
    says(&said, "the coordinator's proof has ");
    assert!(
        said.contains("earlier proofs of this run left 0 of the 33554432 bytes"),
        "{said}"
    );

    let gone = |dir: &Folder| fs::remove_file(dir.path().join(".prepared-0.bin")).unwrap();
    let said = stopped(Meeting {
        between: gone,
        ..Meeting::default()
    });
    says(
        &said,
        "the coordinator's index of the proof cannot be used: it could not be opened",
    );

    let other = |dir: &Folder| fs::write(dir.path().join(".prepared-0.bin"), b"other").unwrap();
    let said = stopped(Meeting {
        between: other,
        ..Meeting::default()
    });
    says(
        &said,
        "the coordinator's index of the proof cannot be used: its bytes differ",
    );

    let said = stopped(Meeting {
        before: |dir| writable(dir, false),
        between: |dir| writable(dir, true),
        ..Meeting::default()
    });
    says(&said, "the coordinator could not write its index: ");

    let said = stopped(Meeting {
        package: false,
        snapshot: Some("other"),
        ..Meeting::default()
    });
    says(
        &said,
        "every file and folder of its proof matches the coordinator's",
    );
}
