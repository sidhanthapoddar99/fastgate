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
    checkout.write(".gitignore", "node_modules/\ntarget/\n");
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
    let c = consumers();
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
        let changed = fastgate_cache::declared::Preparation::changes([(
            prior.paths.as_ref(),
            current.paths.as_ref(),
        )]);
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
            assert_eq!(prior.paths, current.paths, "{name}");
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

/// What a consumer stopped at the handoff says: the coordinator proves `web`, a package changes,
/// the coordinator's indexes may take `budget` bytes, and `between` runs before the worker looks.
fn stopped(budget: usize, between: impl FnOnce(&Folder)) -> String {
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
    c.write(
        "web/node_modules/pkg/package.json",
        r#"{"version":"2.0.0"}"#,
    );
    let prior = before["web"].as_ref().expect("coordinator proof");
    let mut evidence = Evidence::with_budget(&dir, budget);
    let mut seal = Seal::default();
    evidence.attach(&mut seal, &prior.paths);
    between(&dir);
    let worker_dir = c.claim("web");
    let mut worker = c.run(&c.home, &worker_dir, &languages);
    worker.set_coordinator_snapshot("web", Some(prior.snapshot.clone()), None);
    worker.expect_preparation("web", &seal);
    let seen = worker.look_up(c.asked(&["web".to_owned()]), &[]);
    let admission = worker.verify_preparation("web", seen.snapshots.get("web"), &seal);
    assert!(
        admission.is_err(),
        "the changed package must stop the consumer"
    );
    worker.blocked_preparation("web", "build", &seal, &dir)
}

#[test]
fn a_stopped_consumer_names_the_changed_path_from_the_index() {
    let said = stopped(32 << 20, |_| {});
    assert!(
        said.contains("`web/node_modules/pkg/package.json`"),
        "{said}"
    );
}

#[test]
fn a_stopped_consumer_says_the_run_spent_the_budget_for_indexes() {
    let said = stopped(0, |_| {});
    assert!(!said.contains("path details unavailable"), "{said}");
    assert!(said.contains("no path named: its proof has "), "{said}");
    assert!(
        said.contains("earlier proofs of this run left 0 of the 33554432 bytes"),
        "{said}"
    );
}

#[test]
fn a_stopped_consumer_says_its_index_cannot_be_read() {
    let gone = |dir: &Folder| fs::remove_file(dir.path().join(".prepared-0.bin")).unwrap();
    let said = stopped(32 << 20, gone);
    assert!(!said.contains("path details unavailable"), "{said}");
    assert!(
        said.contains("no path named: the coordinator's index of the proof cannot be used: it could not be opened"),
        "{said}"
    );
}
