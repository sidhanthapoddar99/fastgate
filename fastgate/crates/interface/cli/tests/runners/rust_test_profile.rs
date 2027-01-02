//! Real Cargo reports the profile fastgate passes for native tests and doctests.

use super::rust_overrides_cases::configure;
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::recorder::Recorder;
use crate::common::{Sample, code, document, fixture, stderr, stdout, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

const HOST: &str = "[profile.dev.build-override]\nopt-level = 3\ndebug = 2\n";
const TEST_PROFILE: (&str, &str) = (
    "languages/rust.yaml",
    "profile: { opt-level: 0, debug: false, incremental: false }\n",
);
const GROUPS: &str = "\
main: { packages: [profile-main] }
second: { packages: [profile-second] }
release: { packages: [profile-main], programs: [lib], build-type: release }";
const BOTH: [&str; 2] = ["rust.main", "rust.second"];

struct Workspace {
    sample: Sample,
    cargo: Recorder,
}

impl Workspace {
    fn new(profiles: &str, cargo_config: Option<&str>) -> Self {
        let rust = boundary(GROUPS);
        let sample = Sample::with_config(&[("boundaries/rust.yaml", &rust), TEST_PROFILE]);
        let root = sample.dir.path();
        write(
            root,
            "Cargo.toml",
            &format!(
                "[workspace]\nresolver = '3'\nmembers = ['main', 'second']\nexclude = ['helper']\n{profiles}"
            ),
        );
        write_packages(root);
        if let Some(config) = cargo_config {
            write(root, ".cargo/config.toml", config);
        }
        generate_lockfile(root);
        let cargo = Recorder::new();
        Self { sample, cargo }
    }

    fn run(&self, checks: &[&str]) -> Value {
        let (doc, exit) = document(&self.output(checks));
        assert_eq!(exit, 0, "{doc}");
        doc
    }

    fn output(&self, checks: &[&str]) -> std::process::Output {
        let home = self.sample.home.path().join("fastgate=fixture");
        let mut args = vec!["run", "--only", "tests", "--json"];
        args.extend_from_slice(checks);
        fixture::run(self.sample.dir.path(), &home, &args, &self.cargo.env())
    }

    fn generated(&self, kind: &str) -> String {
        let mut copies = self.cargo.read(kind, "config.toml").into_iter();
        let first = copies.next().expect("Cargo received a config");
        assert!(
            copies.all(|other| other == first),
            "Cargo received different configs"
        );
        first
    }

    fn artifacts(&self) -> Vec<Value> {
        fs::read_to_string(self.cargo.build().join("stdout"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("Cargo JSON"))
            .filter(|line| line["reason"] == "compiler-artifact")
            .collect()
    }
}

fn write_packages(root: &Path) {
    for (dir, name, extra, source) in [
        (
            "main",
            "profile-main",
            "[build-dependencies]\nprofile-helper = { path = '../helper' }\n",
            "/// A test of the library.\n/// ~~~\n/// assert_eq!(profile_main::answer(), 42);\n/// ~~~\npub fn answer() -> u8 { 42 }\n#[test]\nfn ok() { assert_eq!(answer(), 42); }\n",
        ),
        ("second", "profile-second", "", "#[test]\nfn ok() {}\n"),
        ("helper", "profile-helper", "", "pub fn build() {}\n"),
    ] {
        write(
            root,
            &format!("{dir}/Cargo.toml"),
            &format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
        );
        write(root, &format!("{dir}/src/lib.rs"), source);
    }
    write(
        root,
        "main/build.rs",
        "fn main() { profile_helper::build(); }\n",
    );
}

fn assert_profile(artifact: &Value, level: &str, debug: u8) {
    assert_eq!(artifact["profile"]["opt_level"], level, "{artifact}");
    assert_eq!(artifact["profile"]["debuginfo"], debug, "{artifact}");
}

#[test]
fn rust_test_profile_rewrites_existing_selectors_for_one_group_and_its_doctests() {
    let workspace = Workspace::new(
        &format!(
            "{HOST}\n[profile.dev.package.'*']\nopt-level = 2\ndebug = 1\n\
                 [profile.release]\nopt-level = 2\ndebug = 1"
        ),
        Some("[profile.test.package.'profile-main:0.1.0']\nopt-level = 's'\ndebug = true"),
    );
    let report = workspace.run(&BOTH);
    let rows = report["targets"].as_array().unwrap();
    assert!(
        rows.iter().all(|row| row["rust_build"] == "group"),
        "{report}"
    );
    assert_eq!(workspace.cargo.calls("build").len(), 1);
    let generated = workspace.generated("build");
    assert_eq!(generated, workspace.generated("docs"));
    let doc: toml::Value = toml::from_str(&generated).unwrap();
    let packages = doc["profile"]["test"]["package"].as_table().unwrap();
    assert_eq!(
        packages.keys().map(String::as_str).collect::<Vec<_>>(),
        ["*", "profile-main:0.1.0", "profile-second@0.1.0"]
    );
    let artifacts = workspace.artifacts();
    let helper = artifacts
        .iter()
        .find(|row| row["target"]["name"] == "profile_helper")
        .unwrap();
    assert_profile(helper, "2", 0);
    let main_test = artifacts
        .iter()
        .find(|row| row["target"]["name"] == "profile_main" && row["profile"]["test"] == true)
        .unwrap();
    // Named project crate keeps its own opt-level while debug = 0 applies everywhere.
    assert_profile(main_test, "s", 0);
    let second_test = artifacts
        .iter()
        .find(|row| row["target"]["name"] == "profile_second" && row["profile"]["test"] == true)
        .unwrap();
    assert_profile(second_test, "0", 0);
}

#[test]
fn rust_test_profile_leaves_build_dependencies_under_their_existing_host_settings() {
    let workspace = Workspace::new(HOST, None);
    workspace.run(&["rust.main"]);
    let generated: toml::Value = toml::from_str(&workspace.generated("build")).unwrap();
    let profile = generated["profile"].as_table().unwrap();
    assert_eq!(
        profile.keys().map(String::as_str).collect::<Vec<_>>(),
        ["test"]
    );
    assert_eq!(profile["test"].as_table().unwrap().len(), 3);
    let artifacts = workspace.artifacts();
    let helper = artifacts
        .iter()
        .find(|row| row["target"]["name"] == "profile_helper")
        .unwrap();
    assert_profile(helper, "3", 2);
    let tests: Vec<_> = artifacts
        .iter()
        .filter(|row| row["profile"]["test"] == true)
        .collect();
    assert_eq!(tests.len(), 1);
    assert_profile(tests[0], "0", 0);
}

#[test]
fn rust_test_profile_does_not_apply_to_an_explicit_release_profile() {
    let release = Workspace::new("[profile.release]\nopt-level = 2\ndebug = 1", None);
    release.run(&["rust.release"]);
    assert!(!release.cargo.build().join("config.toml").exists());
    let artifacts = release.artifacts();
    let tests: Vec<_> = artifacts
        .iter()
        .filter(|row| row["profile"]["test"] == true)
        .collect();
    assert_eq!(tests.len(), 1);
    assert_profile(tests[0], "2", 1);
}

#[test]
fn rust_test_profile_names_an_unreadable_cargo_config_before_any_build() {
    let workspace = Workspace::new("", None);
    write(workspace.sample.dir.path(), ".cargo/config.toml", "[bad");
    let out = workspace.output(&["rust.main"]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("config.toml"), "{}", stdout(&out));
    assert!(workspace.cargo.calls("build").is_empty());
}

#[test]
fn rust_test_profile_reaches_each_part_of_a_check() {
    let workspace = Workspace::new("", None);
    let root = workspace.sample.dir.path();
    let helper = "pub fn build() {}\n#[test]\nfn ok() {}\n";
    write(root, "helper/src/lib.rs", helper);
    generate_lockfile(&root.join("helper"));
    let both = "['main/**', 'second/**', 'Cargo.*', 'helper/**']";
    let rust = boundary("suite: { programs: [lib] }").replace("['**']", both);
    let config = [("boundaries/rust.yaml", &*rust), TEST_PROFILE];
    workspace.sample.config(&config);
    let report = workspace.run(&["rust.suite"]);
    let parts = report["targets"][0]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{report}");
    assert!(
        parts.iter().all(|part| part["status"] == "passed"),
        "{report}"
    );
    let calls = workspace.cargo.read("build", "args");
    assert_eq!(calls.len(), 2, "one for each Cargo project: {calls:?}");
    assert!(calls.iter().all(|call| call.contains("--config ")));
}

#[test]
fn rust_test_profile_groups_checks_with_the_same_recipe() {
    let workspace = Workspace::new("", None);
    let rust = boundary(&GROUPS.replace(" }", ", recipes: [prep] }"));
    workspace.sample.config(&[
        ("boundaries/rust.yaml", &rust),
        ("recipes/prep.yaml", "run: ['true']\n"),
        TEST_PROFILE,
    ]);
    let report = workspace.run(&BOTH);
    let targets = report["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2, "{report}");
    assert!(
        targets.iter().all(|target| target["rust_build"] == "group"),
        "{report}"
    );
    assert_shared_build(&workspace);
}

fn assert_shared_build(workspace: &Workspace) {
    let calls = fs::read_to_string(workspace.cargo.build().join("args")).unwrap();
    assert!(
        calls.contains("--config ")
            && calls.contains("-p profile-main")
            && calls.contains("-p profile-second"),
        "{calls}"
    );
}

#[test]
fn project_with_ignored_package_env_and_dead_url_selector_runs_green_without_new_keys() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let odd = root.join("odd-dir");
    write(
        root,
        "Cargo.toml",
        &format!(
            "[workspace]\nmembers = ['odd-dir']\nresolver = '3'\n\
             [profile.dev.package.'path+file://{}#0.1.0']\nopt-level = 2\n",
            odd.display()
        ),
    );
    write(
        root,
        "odd-dir/Cargo.toml",
        "[package]\nname = 'own-b'\nversion = '0.1.0'\nedition = '2021'\n",
    );
    write(root, "odd-dir/src/lib.rs", "#[test]\nfn ok() {}\n");
    let rust = boundary("b: { packages: [own-b], programs: [lib] }");
    sample.config(&[("boundaries/rust.yaml", &rust)]);
    generate_lockfile(root);
    let home = sample.home.path().join("fastgate=fixture");
    let (doc, exit) = fixture::run_json(
        root,
        &home,
        &["run", "--json", "rust.b"],
        &[("CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL", "2")],
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
}

#[test]
fn missing_other_workspace_lockfile_is_named_in_unknown_crate_error() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "x/Cargo.toml", "[workspace]\nmembers = ['one']\n");
    write_crate(root, "x/one", "", "#[test]\nfn ok() {}\n");
    write(root, "y/Cargo.toml", "[workspace]\nmembers = ['two']\n");
    write_crate(root, "y/two", "", "#[test]\nfn ok() {}\n");
    let groups = "one: { packages: [one], programs: [lib] }\n\
                  two: { packages: [two], programs: [lib] }";
    configure(&sample, groups, "{ package: { one: { opt-level: 1 } } }");
    generate_lockfile(&root.join("y"));
    let home = sample.home.path().join("fastgate=fixture");
    let out = fixture::run(root, &home, &["run", "--json", "rust.two"], &[]);
    assert_eq!(code(&out), 2, "{}\n{}", stdout(&out), stderr(&out));
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(
        text.contains("FG2039") && text.contains("x/Cargo.lock"),
        "{text}"
    );
}

#[test]
fn cross_build_target_keeps_host_build_dependency_in_resolved_metadata() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = ['app', 'hdep']\nresolver = '3'\n",
    );
    write_crate(root, "hdep", "", "pub fn v() -> u32 { 1 }\n");
    write(root, "app/build.rs", "fn main() { let _ = hdep::v(); }\n");
    write_crate(
        root,
        "app",
        "[target.'cfg(target_arch = \"x86_64\")'.build-dependencies]\nhdep = { path = '../hdep' }\n",
        "#[test]\nfn ok() {}\n",
    );
    write(
        root,
        ".cargo/config.toml",
        "[build]\ntarget = 'aarch64-unknown-linux-gnu'\n",
    );
    let app = "app: { packages: [app], programs: [lib] }";
    configure(&sample, app, "{ package: { hdep: { opt-level: 3 } } }");
    generate_lockfile(root);
    let home = sample.home.path().join("fastgate=fixture");
    let cargo = Recorder::new();
    let _ = fixture::run(root, &home, &["run", "--json", "rust.app"], &cargo.env());
    let recorded = cargo.read("metadata", "args").concat();
    assert!(
        recorded.contains("--filter-platform aarch64-unknown-linux-gnu")
            && recorded.matches("--filter-platform ").count() >= 2,
        "expected both target and host --filter-platform in metadata call:\n{recorded}"
    );
}
