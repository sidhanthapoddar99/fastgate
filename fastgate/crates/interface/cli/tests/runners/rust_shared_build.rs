//! A run tells the build that several of its checks share: what it cost, who waited for it, and
//! that it set the end of the run.

use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{
    FIXED_QUEUE, RUN_MEMORY, Sample, code, commit, conforms, document, fixture, stdout, target,
};
use serde_json::{Value, json};

const CRATES: [&str; 2] = ["alpha", "beta"];
const CHECKS: [&str; 2] = ["rust.alpha", "rust.beta"];

/// Two checks that wait for one script, and a Cargo whose build of their tests takes 5 seconds.
struct Checkout {
    sample: Sample,
    _tools: tempfile::TempDir,
    path: String,
}

impl Checkout {
    fn new() -> Self {
        Self::with_recipe("")
    }

    fn with_recipe(extra: &str) -> Self {
        let groups = CRATES.map(|name| {
            format!("{name}: {{ packages: [{name}], programs: [lib], recipes: [generate] }}\n")
        });
        let generate = format!(
            "run: [sh, -c, 'sleep 1; touch made']\nreads: [Cargo.lock]\n\
             writes: [made]\nlimit: 30s\n{extra}"
        );
        let sample = Sample::with_config(&[
            ("boundaries/rust.yaml", &boundary(&groups.concat())),
            ("recipes/generate.yaml", &generate),
        ]);
        let root = sample.dir.path();
        let test = "#[test]\nfn passes() {}\n";
        write_workspace(root, &CRATES.map(|name| (name, "", test)));
        generate_lockfile(root);
        sample.write(".gitignore", "/target\n/made\n");
        commit(root, "crates");
        let tools = tempfile::tempdir().expect("tools");
        let slow = "case \"$*\" in *--no-run*) sleep 5 ;; esac\n";
        Self {
            path: fixture::cargo_shim(tools.path(), slow),
            _tools: tools,
            sample,
        }
    }

    /// fastgate with `args`, which passed.
    fn ran(&self, args: &[&str]) -> std::process::Output {
        let mut command = self.sample.kept_command();
        command.env("PATH", &self.path).args(args);
        let out = command
            .envs([FIXED_QUEUE, RUN_MEMORY])
            .output()
            .expect("fastgate runs");
        assert_eq!(code(&out), 0, "{out:?}");
        out
    }

    fn run(&self) -> Value {
        let (doc, _) = document(&self.ran(&["run", CHECKS[0], CHECKS[1], "--json"]));
        conforms(&self.sample, &["run"], &doc);
        doc
    }

    /// The last run as the store has it.
    fn kept(&self) -> Value {
        let (doc, _) = self.sample.json(&["status", "--machine"]);
        conforms(&self.sample, &["status"], &doc);
        doc["status"]["commands"]["runs"][0].clone()
    }
}

fn ms(value: &Value) -> u64 {
    value.as_u64().unwrap_or_else(|| panic!("a time: {value}"))
}

/// The one of the two that made the build, and the one that waited for it.
fn maker_and_user(doc: &Value) -> [&'static str; 2] {
    let made = |name: &str| target(doc, name)["shared_builds"].is_null();
    match CHECKS.map(made) {
        [true, false] => CHECKS,
        [false, true] => [CHECKS[1], CHECKS[0]],
        both => panic!("one makes it and the other uses it, {both:?}: {doc}"),
    }
}

/// What the one that waited says of the build.
fn assert_told(doc: &Value, [maker, user]: [&str; 2]) {
    let uses = &target(doc, user)["shared_builds"];
    assert_eq!(uses.as_array().map(Vec::len), Some(1), "{doc}");
    let build = &uses[0];
    let said = [&build["made_by"], &build["packages"], &build["passed"]];
    assert_eq!(said, [&json!(maker), &json!(CRATES), &json!(true)]);
    let least = [("wall_ms", 5_000), ("waited_ms", 3_000), ("cpu_ms", 1)];
    let short = least.iter().find(|(key, least)| ms(&build[*key]) < *least);
    assert_eq!(short, None, "{build}");
    let queued = CHECKS.map(|name| target(doc, name)["in_run_queue_reason"].clone());
    assert_eq!(queued, ["step", "step"], "{doc}");
}

/// The script, then the build, then only the tests of the check that ended last.
fn assert_end(doc: &Value, maker: &str) {
    let works = doc["end_set_by"]["works"].as_array().expect("the works");
    let kinds: Vec<_> = works.iter().map(|work| &work["kind"]).collect();
    assert_eq!(kinds, ["step", "build", "target"], "{works:?}");
    let names = [&works[0]["name"], &works[1]["made_by"]];
    assert_eq!(names, ["generate", maker], "{works:?}");
    let (build, tests) = (ms(&works[1]["ms"]), ms(&works[2]["ms"]));
    assert!(build >= 5_000 && tests < 5_000, "{works:?}");
}

/// The store has the same as the report.
fn assert_kept(kept: &Value, doc: &Value, [maker, user]: [&str; 2]) {
    let told = &target(doc, user)["shared_builds"][0];
    let builds = kept["graph"]["builds"].as_array().expect("its builds");
    assert_eq!(builds.len(), 1, "{kept}");
    let build = &builds[0];
    let users = json!([{"target": user, "waited_ms": told["waited_ms"]}]);
    assert_eq!(build["made_by"], maker, "{kept}");
    assert_eq!(build["users"], users, "{kept}");
    assert_eq!(build["wall_ms"], told["wall_ms"], "{kept}");
    assert_eq!(kept["targets"][0]["held"]["queued_for"], "step", "{kept}");
}

#[test]
fn a_run_keeps_the_build_that_its_checks_share_and_an_unchanged_one_keeps_nothing() {
    let checkout = Checkout::new();
    let doc = checkout.run();
    let both = maker_and_user(&doc);
    assert_told(&doc, both);
    let programs = &target(&doc, both[0])["rebuilt"][0]["programs"];
    for name in CRATES {
        assert!(programs[name].as_u64().is_some_and(|n| n > 0), "{programs}");
    }
    assert!(target(&doc, both[1])["rebuilt"].is_null());
    assert_end(&doc, both[0]);
    assert_kept(&checkout.kept(), &doc, both);

    let doc = checkout.run();
    assert_eq!(doc["end_set_by"], Value::Null, "nothing ran: {doc}");
    assert!(
        CHECKS
            .iter()
            .all(|name| target(&doc, name)["rebuilt"].is_null())
    );
    let kept = checkout.kept();
    assert_eq!(kept["targets"], json!([]), "each reused its pass: {kept}");
    assert_eq!(kept["graph"]["builds"], Value::Null, "{kept}");
}

#[test]
fn a_run_and_a_gate_name_what_set_their_end() {
    let checkout = Checkout::with_recipe("reuse: false\n");
    let said = |text: &str| {
        let mut lines = text.lines();
        let line = lines.find(|line| line.ends_with(" set the end of the run"));
        let line = line.unwrap_or_else(|| panic!("no such line: {text}"));
        assert!(line.starts_with("generate 1."), "{line}");
        assert!(
            line.contains(", then the build of alpha and beta "),
            "{line}"
        );
    };
    said(&stdout(
        &checkout.ran(&["run", CHECKS[0], CHECKS[1], "--agent"]),
    ));
    for name in CRATES {
        let file = format!("{name}/src/lib.rs");
        checkout.sample.write(&file, "#[test]\nfn edited() {}\n");
    }
    std::fs::remove_file(checkout.sample.dir.path().join("made")).expect("remove recipe output");
    said(&stdout(&checkout.ran(&["run", "--only", "tests"])));
    // The grant of a gate is older than its tests, and still they say what they waited for.
    let kept = checkout.kept();
    let targets = kept["targets"].as_array().expect("its targets");
    let held: Vec<_> = targets.iter().map(|t| &t["held"]).collect();
    assert_eq!(held.len(), 2, "{kept}");
    for held in held {
        assert_eq!(held["queued_for"], "step", "{kept}");
        assert!((1_000..60_000).contains(&ms(&held["queued_ms"])), "{kept}");
    }
}

/// When every selected check waits on a synchronous recipe, waiting time
/// before the checks start is recorded as `"step"` (never `"setup"`) and the recipe appears first
/// in `end_set_by`.
#[test]
fn a_run_with_a_sync_recipe_names_step_and_end_set_by() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = std::fs::remove_dir_all(root.join(".fastgate"));
    sample.write(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
    sample.write(
        ".fastgate/recipes/generate.yaml",
        "run: [sh, -c, 'sleep 1; touch made']\nreads: [Cargo.lock]\nwrites: [made]\nlimit: 30s\n",
    );
    sample.write(
        ".fastgate/boundaries/rust.yaml",
        "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  alpha: { packages: [alpha], programs: [lib], recipes: [generate] }\n  \
         beta: { packages: [beta], programs: [lib], recipes: [generate] }\n",
    );
    let test = "#[test]\nfn passes() {}\n";
    write_workspace(root, &CRATES.map(|name| (name, "", test)));
    generate_lockfile(root);
    sample.write(".gitignore", "/target\n/made\n");
    commit(root, "sync recipe crates");
    let tools = tempfile::tempdir().expect("tools");
    let slow = "case \"$*\" in *--no-run*) sleep 5 ;; esac\n";
    let path = fixture::cargo_shim(tools.path(), slow);
    let mut command = sample.kept_command();
    command
        .env("PATH", &path)
        .args(["run", "rust.alpha", "rust.beta", "--json"]);
    let out = command
        .envs([FIXED_QUEUE, RUN_MEMORY])
        .output()
        .expect("fastgate runs");
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    let queued =
        ["rust.alpha", "rust.beta"].map(|name| target(&doc, name)["in_run_queue_reason"].clone());
    assert_eq!(queued, ["step", "step"], "{doc}");
    let works = doc["end_set_by"]["works"].as_array().expect("the works");
    let kinds: Vec<_> = works.iter().map(|work| &work["kind"]).collect();
    assert_eq!(kinds, ["step", "build", "target"], "{works:?}");
    assert_eq!(works[0]["name"], "generate", "{works:?}");
}
