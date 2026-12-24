//! Compare the coordinator's batch with each worker's own single-target
//! lookup. Package visibility must depend on the consumer, not its peers.
use super::*;
use crate::verdict_cache::preparation::{Evidence, Revisions, Seal};
use crate::verdict_cache::snapshot;

pub(super) fn consumers() -> Checkout {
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
    committed_checkout(root);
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

/// The consumers, with `web` reading `reads` and every file under `web/vendor` through its
/// boundary's include. The project leaves the build folders below out of every key, as one leaves
/// Cargo's.
fn with_read_folders(reads: &str) -> Checkout {
    let mut c = consumers();
    let web = format!(
        "paths=['web/**']\ninclude=['web/vendor/**']\n[target.web]\nrunner='command'\n\
         command=['sh','web/run']\nneeds=['build']\nreads=[{reads}]\n"
    );
    c.write(".fastgate/boundaries/web-src.toml", &web);
    let ignore = "logs\n!/logs/\n/logs/*\n!/logs/.gitignore\n/web/data/target\n/web/target\n";
    c.write(".fastignore", ignore);
    put(&c, "web/data/seed.json", "{}");
    put(&c, "web/vendor/lib.txt", "vendored");
    recommit(&mut c);
    c
}

/// As [`with_read_folders`] with no read of its own, and a target `user` in another boundary that
/// reaches `web`'s include through `uses`.
fn with_a_user_of_the_include() -> Checkout {
    let mut c = with_read_folders("");
    let user = "paths=['two.txt']\nuses=['web-src']\n[target.user]\nrunner='command'\n\
                command=['sh','web/run']\nneeds=['build']\n";
    c.write(".fastgate/boundaries/zz-uses.toml", user);
    c.write("two.txt", "2");
    c.names.push("user".into());
    recommit(&mut c);
    c
}

pub(super) fn recommit(c: &mut Checkout) {
    let root = c.loaded.root.clone();
    committed_checkout(&root);
    c.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
}

const JSON: &str = "'web/data/*.json'";
const TREE: &str = "'web/data/**'";

/// After the steps, a new name beside a target's reads that no read counts stops no consumer: a
/// build folder a tool makes, as Cargo's target folder appears beside a package's manifest; one
/// beside a folder a boundary's include reaches, for the boundary's own target and for one that
/// uses it; and the folder that a missing read would sit in. Each case makes its own checkout,
/// which holds a copy of the test program, so the cases run one after another.
#[test]
fn a_new_name_beside_the_reads_that_no_read_counts_stops_no_consumer() {
    let built = |c: &Checkout| put(c, "web/data/target/debug/out", "built");
    keyed(with_read_folders(JSON), built, None);
    // No read of its own: only the include makes `web` a folder of its reads.
    let built = |c: &Checkout| put(c, "web/target/debug/out", "built");
    keyed(with_a_user_of_the_include(), built, None);
    let route = |c: &Checkout| fs::create_dir_all(c.loaded.root.join("web/data/target")).unwrap();
    keyed(with_read_folders("'web/data/target/none.txt'"), route, None);
    // Python makes its bytecode from the source beside it, and never loads it without that.
    let mut c = with_read_folders(TREE);
    put(&c, "web/data/mod.py", "V = 1\n");
    c.write(
        ".gitignore",
        "node_modules/\ntarget/\n.venv/\n__pycache__/\n",
    );
    recommit(&mut c);
    let bytecode = "web/data/__pycache__/mod.cpython-314.pyc";
    keyed(c, |c| put(c, bytecode, "code"), None);
}

/// Every change a read counts still stops the consumer: a new file a read matches, one deleted
/// under a `**` read, a missing literal read that appears, a matching file and a new empty folder
/// below a tree the project leaves out but a read names, and a folder of the reads swapped for a
/// link to the same files. A `**` read around that tree does not name it.
#[test]
fn a_change_a_read_counts_still_stops_its_consumer() {
    let new = "web/data/new.json";
    keyed(with_read_folders(JSON), |c| put(c, new, "{}"), Some(new));
    let delete = |c: &Checkout| fs::remove_file(c.loaded.root.join("web/data/seed.json")).unwrap();
    let removed = Expect {
        removed: true,
        keyed: true,
        ..Expect::default()
    };
    compare_named(with_read_folders(TREE), delete, removed);
    let appears = "web/data/target/none.txt";
    let read = format!("'{appears}'");
    keyed(
        with_read_folders(&read),
        |c| put(c, appears, "now"),
        Some(appears),
    );
    let below = "web/data/target/x.json";
    let inside = "'web/data/target/**'";
    let made = |c: &Checkout| put(c, below, "{}");
    keyed(with_read_folders(TREE), made, None);
    keyed(with_read_folders(inside), made, Some(below));
    let empty =
        |c: &Checkout| fs::create_dir_all(c.loaded.root.join("web/data/target/debug")).unwrap();
    keyed(
        with_read_folders(inside),
        empty,
        Some("web/data/target/debug"),
    );
    let swap = |c: &Checkout| {
        let root = &c.loaded.root;
        fs::rename(root.join("web/data"), root.join("web/real")).unwrap();
        // Relative to the link's own folder, so `web/data` points at `web/real`.
        let link = root.join("web/data");
        fastgate_base::fs::link::symlink(std::path::Path::new("real"), &link).unwrap();
    };
    let names = ["web/data/seed.json", "web/real/seed.json"];
    let both = Expect {
        paths: &names,
        keyed: true,
        ..Expect::default()
    };
    compare_named(with_read_folders(JSON), swap, both);
}

/// Across the steps a folder of the reads keeps its stamp, so a step that makes and removes a
/// file there makes the steps run once more.
#[test]
fn a_folder_of_the_reads_keeps_its_stamp_across_the_steps() {
    let c = with_read_folders(JSON);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let before = looked(&c, &dir, &languages);
    make_and_remove(&c);
    let after = looked(&c, &c.claim("again"), &languages);
    let (old, new) = (
        before["web"].as_ref().unwrap(),
        after["web"].as_ref().unwrap(),
    );
    assert_ne!(old, new);
    let (paths, _) =
        fastgate_cache::declared::Preparation::changes([(old.paths.as_ref(), new.paths.as_ref())]);
    assert!(
        paths.contains(&std::path::PathBuf::from("web/data")),
        "{paths:?}"
    );
}

/// A target that used another target's build keeps the folders' stamps between the coordinator's
/// look and its own, because the build ran between them and may have read a file made and removed
/// there. The handoff admits it, but its pass is not stored and the next run runs it again.
#[test]
fn a_borrowed_build_keeps_the_folder_stamps_and_stores_no_pass() {
    assert!(borrowed(|_| {}), "the control stores its pass");
    assert!(
        !borrowed(make_and_remove),
        "a file made and removed stores no pass"
    );
}

/// Makes and removes a file a read of `web` matches.
fn make_and_remove(c: &Checkout) {
    let made = c.loaded.root.join("web/data/made.json");
    fs::write(&made, "{}").unwrap();
    fs::remove_file(&made).unwrap();
}

/// Whether `web`, which used another target's build, stores its pass when `between` happens
/// between the coordinator's look and its own, and the next run reuses it.
fn borrowed(between: fn(&Checkout)) -> bool {
    let c = with_read_folders(JSON);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let before = looked(&c, &dir, &languages);
    between(&c);
    let prior = before["web"].as_ref().expect("coordinator proof");
    let mut seal = Seal::default();
    Evidence::new(&handing(&dir)).attach(&mut seal, &prior.paths);
    let worker_dir = c.claim("web");
    let mut worker = c.run(&c.home, &worker_dir, &languages);
    worker.set_coordinator_snapshot("web", Some(prior.snapshot.clone()), None);
    worker.expect_preparation("web", &seal);
    let seen = worker.look_up(c.asked(&["web".to_owned()]), &[]);
    let admission = worker.verify_preparation("web", seen.snapshots.get("web"), &seal);
    assert!(admission.is_ok(), "{admission:?}");
    let mut report = passing_report(&["web"]);
    let compiler = None;
    report.targets[0].shared_build = Some(crate::contract::SharedBuild {
        compiler,
        ..crate::contract::SharedBuild::default()
    });
    let finished = worker.finish(&report, Ok(()));
    let stored = finished.notes["web"]
        .why
        .contains("a verified pass was stored");
    let next_dir = c.claim("next");
    let mut next = c.run(&c.home, &next_dir, &languages);
    let reused = next
        .decide_all(&c.asked(&["web".to_owned()]))
        .reused
        .contains_key("web");
    assert_eq!(stored, reused, "{}", finished.notes["web"].why);
    stored
}

/// Writes `text` at `path`, making its folders.
pub(super) fn put(c: &Checkout, path: &str, text: &str) {
    let path = c.loaded.root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn compare_in(c: Checkout, change: impl FnOnce(&Checkout), web_change: Option<&str>) {
    let paths = web_change.as_slice();
    compare_named(
        c,
        change,
        Expect {
            paths,
            ..Expect::default()
        },
    );
}

/// Another target may have written since what a step read, so a worker whose coordinator ran the
/// steps and gives no look after them must not look itself.
#[test]
fn a_worker_without_a_look_after_the_steps_can_store_no_pass() {
    let mut c = consumers();
    c.write("fastgate.toml", "[step.build]\ncommand=['sh','prepare']\n");
    let root = c.loaded.root.clone();
    committed_checkout(&root);
    c.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let languages = Languages::new();
    let web = c.asked(&["web".to_owned()]);
    for (told, stores) in [(Some(Ok("files".to_owned())), true), (None, false)] {
        let dir = c.claim(&format!("stores-{stores}"));
        let mut worker = c.run(&c.home, &dir, &languages);
        worker.tell_after_steps("web", told);
        worker.look_up(web.clone(), &[]);
        let why = worker
            .decisions
            .get("web")
            .map(|(_, note)| note.why.clone());
        assert_eq!(worker.inspected("web"), stores, "{why:?}");
    }
}

/// The look before the steps says nothing of what they may have read, so it does not stand in for
/// one that failed after them.
#[test]
fn a_failed_look_after_the_steps_leaves_no_older_one() {
    let mut c = consumers();
    c.write("fastgate.toml", "[step.build]\ncommand=['sh','prepare']\n");
    let root = c.loaded.root.clone();
    committed_checkout(&root);
    let file = root.join("fastgate.toml");
    c.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let languages = Languages::new();
    let web = c.asked(&["web".to_owned()]);
    let config = fs::read_to_string(&file).unwrap();
    for fails in [false, true] {
        let dir = c.claim(&format!("fails-{fails}"));
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_all(&web);
        assert!(run.inspected("web"));
        if fails {
            fs::write(&file, "another config").unwrap();
        }
        let asked = web.iter().cloned();
        let asked = asked.map(|(name, environment)| (name, environment, Vec::new()));
        run.look_after_steps(asked.collect());
        fs::write(&file, &config).unwrap();
        run.look_up_after_steps("web");
        assert_eq!(run.inspected("web"), !fails);
    }
}

/// What a change does to `web` at the handoff.
#[derive(Default)]
struct Expect<'a> {
    /// The paths the worker names.
    paths: &'a [&'a str],
    /// Whether it removed a path, which the coordinator's index holds by a digest of its name.
    removed: bool,
    /// Whether the handoff admits a consumer exactly when its ordinary pass key did not change.
    /// An installed package's caches change that key but never the handoff's.
    keyed: bool,
}

impl Expect<'_> {
    fn stops(&self) -> bool {
        self.removed || !self.paths.is_empty()
    }
}

/// As [`compare_in`], where the handoff admits a consumer exactly when its ordinary key held.
fn keyed(c: Checkout, change: impl FnOnce(&Checkout), web_change: Option<&str>) {
    let paths = web_change.as_slice();
    compare_named(
        c,
        change,
        Expect {
            paths,
            keyed: true,
            ..Expect::default()
        },
    );
}

/// The coordinator's look of every consumer, from `dir`.
pub(super) fn looked(c: &Checkout, dir: &Folder, languages: &Languages<'_>) -> Revisions {
    let mut coordinator = c.run(&c.home, dir, languages);
    coordinator.capture_preparation();
    let jobs = c
        .asked(&c.names)
        .into_iter()
        .map(|(name, env)| (name, env, Vec::new()))
        .collect();
    coordinator.part_snapshots(jobs);
    coordinator.take_preparation()
}

/// The parts of the ordinary pass key of `name`, from a look of its own.
fn ordinary(c: &Checkout, look: &str, name: &str, languages: &Languages<'_>) -> Parts {
    let dir = c.claim(&format!("{look}-{name}"));
    let mut run = c.run(&c.home, &dir, languages);
    let asked = c.asked(&[name.to_owned()]);
    let listing = run.moment(&asked, false).expect("a look at the checkout");
    let jobs = run.prepare_jobs(&asked);
    let before = run
        .take(&jobs, &listing, true)
        .remove(0)
        .expect("a snapshot");
    let keys = run.keys(name, &jobs[0].effective, &before).expect("keys");
    keys.own.alone.parts
}

type Parts = BTreeMap<String, String>;

/// As [`compare_in`], where the change does to `web` what `web` expects.
fn compare_named(c: Checkout, change: impl FnOnce(&Checkout), web: Expect<'_>) {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let before = looked(&c, &dir, &languages);
    let names = c.names.iter().filter(|_| web.keyed);
    let keys: BTreeMap<&String, Parts> = names
        .map(|name| (name, ordinary(&c, "before", name, &languages)))
        .collect();
    change(&c);
    let hand_over = handing(&dir);
    let mut evidence = Evidence::new(&hand_over);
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
        let none = Expect::default();
        let expected = if name == "web" { &web } else { &none };
        let paths = expected.paths.iter().map(std::path::PathBuf::from);
        assert_eq!(changed.0, paths.collect::<Vec<_>>(), "{name}");
        assert_eq!(changed.1 > 0, expected.removed, "{name}: {changed:?}");
        if !expected.stops() {
            assert_eq!(prior.paths.digest(), current.paths.digest(), "{name}");
            let handoff = |key: &str| snapshot::handoff(key).to_owned();
            assert_eq!(
                handoff(&prior.snapshot),
                handoff(&current.snapshot),
                "{name}"
            );
        }
        let admission = worker.verify_preparation(name, seen.snapshots.get(name), &seal);
        assert_eq!(
            admission.is_ok(),
            !expected.stops(),
            "{name}: {admission:?}"
        );
        if let Some(key) = keys.get(name) {
            let same_key = *key == ordinary(&c, "after", name, &languages);
            assert_eq!(admission.is_ok(), same_key, "{name}: the ordinary key");
        }
    }
}

/// Makes the files that a coordinator hands its workers in `dir`, as the queue makes them in its
/// own folder.
pub(super) fn handing(dir: &Folder) -> impl Fn() -> std::io::Result<tempfile::NamedTempFile> {
    let dir = dir.path().to_owned();
    move || {
        let mut name = tempfile::Builder::new();
        name.suffix(".plan").tempfile_in(&dir)
    }
}

/// The index that the coordinator wrote in `dir`.
fn index(dir: &Folder) -> std::path::PathBuf {
    let files = fs::read_dir(dir.path()).unwrap().flatten();
    let mut files = files.map(|entry| entry.path());
    files
        .find(|file| file.extension().is_some_and(|ending| ending == "plan"))
        .unwrap()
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
    let hand_over = handing(&dir);
    let mut evidence = Evidence::with_budget(&hand_over, meeting.budget);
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
    worker.blocked_preparation("web", "build", &seal)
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

    let gone = |dir: &Folder| fs::remove_file(index(dir)).unwrap();
    let said = stopped(Meeting {
        between: gone,
        ..Meeting::default()
    });
    says(
        &said,
        "the coordinator's index of the proof cannot be used: it could not be opened",
    );

    let other = |dir: &Folder| fs::write(index(dir), b"other").unwrap();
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

/// The steps' proof starts from the look that its consumer starts from: the one after the build
/// folder is made, or the first one when an input moved between them.
#[test]
fn the_steps_baseline_stays_with_the_look_its_consumer_keeps() {
    for moves in [false, true] {
        let c = consumers();
        let lang = StubRust {
            builds: vec![c.loaded.root.join("out")],
            ..StubRust::default()
        };
        let (dir, languages) = (c.claim("run"), Languages::new().with(&lang));
        let mut run = c.run(&c.home, &dir, &languages);
        run.capture_preparation();
        let asked = c.asked(&["native".to_owned()]);
        let mut decided = run.decide_all(&asked);
        let first = decided.snapshots["native"].clone();
        if moves {
            c.write("native/lib.rs", "// moved\n");
        }
        run.make_build_folders(&asked, &mut decided);
        assert!(c.loaded.root.join("out").is_dir());
        let kept = &decided.snapshots["native"];
        assert_eq!(run.worker_revision("native").unwrap().snapshot, *kept);
        assert_eq!(run.pending["native"].before.key(), kept);
        if moves {
            assert_eq!(*kept, first);
        }
    }
}
