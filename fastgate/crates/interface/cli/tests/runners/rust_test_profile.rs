//! Real Cargo reports the profile fastgate passes for native tests and doctests.

use crate::common::{Sample, code, fixture, stderr, stdout};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const HOST: &str = "[profile.dev.build-override]\nopt-level = 3\ndebug = 2\n";
const TEST_PROFILE: &str =
    "[rust.test-profile]\nopt-level = 0\ndebug = false\nincremental = false\n";
const TARGETS: &str = "
[target.main]
runner = 'rust'
packages = ['profile-main']
[target.second]
runner = 'rust'
packages = ['profile-second']
[target.release]
runner = 'rust'
packages = ['profile-main']
lib = true
profile = 'release'
";

struct Workspace {
    sample: Sample,
    tools: tempfile::TempDir,
    path: String,
}

impl Workspace {
    fn new(profiles: &str, cargo_config: Option<&str>) -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        write(root, "fastgate.toml", TARGETS);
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
        let lock = std::process::Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(lock.status.success(), "{}", stderr(&lock));
        let tools = tempfile::tempdir().unwrap();
        let path = recording(tools.path());
        Self {
            sample,
            tools,
            path,
        }
    }

    fn run(&self, targets: &[&str]) -> Value {
        let out = self.output(targets);
        assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn output(&self, targets: &[&str]) -> std::process::Output {
        let home = self.sample.home.path().join("fastgate=fixture");
        fixture::configure_home(&home);
        write(
            &home,
            "fastgate.toml",
            &format!("{}\n{TEST_PROFILE}", fixture::DISK_RESERVE),
        );
        let mut args = vec!["run", "--json"];
        args.extend_from_slice(targets);
        fixture::run(
            self.sample.dir.path(),
            &home,
            &args,
            &[("PATH", &self.path)],
        )
    }

    fn captures(&self, kind: &str) -> impl Iterator<Item = PathBuf> {
        let prefix = format!("{kind}.");
        fs::read_dir(self.tools.path())
            .unwrap()
            .filter_map(move |entry| {
                let entry = entry.unwrap();
                (entry.file_name().to_string_lossy().starts_with(&prefix)
                    && entry.file_type().unwrap().is_dir())
                .then(|| entry.path())
            })
    }

    fn generated(&self, kind: &str) -> String {
        let mut copies = self
            .captures(kind)
            .map(|dir| fs::read_to_string(dir.join("config.toml")).unwrap());
        let first = copies.next().expect("Cargo received a config");
        assert!(
            copies.all(|other| other == first),
            "Cargo received different configs"
        );
        first
    }

    fn artifacts(&self) -> Vec<Value> {
        let mut builds = self.captures("build");
        let build = builds.next().expect("recorded build");
        assert!(builds.next().is_none(), "more than one build");
        fs::read_to_string(build.join("output"))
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

fn recording(tools: &Path) -> String {
    let path = tools.display();
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = test ]; then
    kind=
    config=
    previous=
    for arg in "$@"; do
        if [ "$previous" = --config ]; then config=$arg; fi
        case "$arg" in
            --no-run) kind=build ;;
            --doc) kind=docs ;;
        esac
        previous=$arg
    done
    if [ -n "$kind" ]; then
        capture=$(mktemp -d '{path}'/"$kind.XXXXXX") || exit 1
        if [ -n "$config" ]; then cp "$config" "$capture/config.toml" || exit 1; fi
        echo "$*" >> '{path}'/"$kind.calls"
        "$real" "$@" > "$capture/output"
        status=$?
        cat "$capture/output"
        exit "$status"
    fi
fi
"#
        ),
    )
}

fn write(root: &Path, name: &str, text: &str) {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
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
    let report = workspace.run(&["main", "second"]);
    let rows = report["targets"].as_array().unwrap();
    assert!(
        rows.iter().all(|row| row["rust_build"] == "group"),
        "{report}"
    );
    assert_eq!(
        fs::read_to_string(workspace.tools.path().join("build.calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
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
    workspace.run(&["main"]);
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
    release.run(&["release"]);
    assert!(
        !release
            .captures("build")
            .next()
            .unwrap()
            .join("config.toml")
            .exists()
    );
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
    let out = workspace.output(&["main"]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("config.toml"), "{}", stdout(&out));
    assert!(!workspace.tools.path().join("build.calls").exists());
}

#[test]
fn rust_test_profile_groups_parts_across_separate_worker_folders() {
    let workspace = Workspace::new("", None);
    let targets = TARGETS.replace("runner = 'rust'", "runner = 'rust'\nselection = 'opt-in'");
    write(
        workspace.sample.dir.path(),
        "fastgate.toml",
        &format!("{targets}\n[target.suite]\nrunner = 'parts'\nparts = ['main', 'second']\n"),
    );
    let report = workspace.run(&["suite"]);
    let parts = report["targets"][0]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{report}");
    assert!(
        parts.iter().all(|part| part["status"] == "passed"),
        "{report}"
    );
    assert_shared_build(&workspace);
}

#[test]
fn rust_test_profile_groups_targets_with_the_same_prepare_step() {
    let workspace = Workspace::new("", None);
    let targets = TARGETS.replace("runner = 'rust'", "runner = 'rust'\nneeds = ['prep']");
    write(
        workspace.sample.dir.path(),
        "fastgate.toml",
        &format!("{targets}\n[step.prep]\ncommand = ['true']\n"),
    );
    let report = workspace.run(&["main", "second"]);
    let targets = report["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2, "{report}");
    assert!(
        targets.iter().all(|target| target["rust_build"] == "group"),
        "{report}"
    );
    assert_shared_build(&workspace);
}

fn assert_shared_build(workspace: &Workspace) {
    let calls = fs::read_to_string(workspace.tools.path().join("build.calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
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
    write(
        root,
        "fastgate.toml",
        "[target.b]\nrunner = 'rust'\npackages = ['own-b']\nlib = true\n",
    );
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(lock.success());
    let home = sample.home.path().join("fastgate=fixture");
    let out = fixture::run(
        root,
        &home,
        &["run", "--json", "b"],
        &[("CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL", "2")],
    );
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
}

#[test]
fn missing_other_workspace_lockfile_is_named_in_unknown_crate_error() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "x/Cargo.toml", "[workspace]\nmembers = ['one']\n");
    write(
        root,
        "x/one/Cargo.toml",
        "[package]\nname = 'one'\nversion = '0.1.0'\nedition = '2021'\n",
    );
    write(root, "x/one/src/lib.rs", "#[test]\nfn ok() {}\n");
    write(root, "y/Cargo.toml", "[workspace]\nmembers = ['two']\n");
    write(
        root,
        "y/two/Cargo.toml",
        "[package]\nname = 'two'\nversion = '0.1.0'\nedition = '2021'\n",
    );
    write(root, "y/two/src/lib.rs", "#[test]\nfn ok() {}\n");
    write(
        root,
        "fastgate.toml",
        "[rust.test.profile.package.one]\nopt-level = 1\n\
         [target.one]\nrunner = 'rust'\nmanifest = 'x/Cargo.toml'\npackages = ['one']\nlib = true\n\
         [target.two]\nrunner = 'rust'\nmanifest = 'y/Cargo.toml'\npackages = ['two']\nlib = true\n",
    );
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline", "-q"])
        .current_dir(root.join("y"))
        .status()
        .unwrap();
    assert!(lock.success());
    let home = sample.home.path().join("fastgate=fixture");
    let out = fixture::run(root, &home, &["run", "--json", "two"], &[]);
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
    let tools = tempfile::tempdir().unwrap();
    let meta_calls = tools.path().join("meta.calls");
    fs::write(&meta_calls, "").unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        &format!(
            "if [ \"$1\" = metadata ]; then printf '%s\\n' \"$*\" >> '{}'; fi\n",
            meta_calls.display()
        ),
    );
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = ['app', 'hdep']\nresolver = '3'\n",
    );
    write(
        root,
        "hdep/Cargo.toml",
        "[package]\nname = 'hdep'\nversion = '0.1.0'\nedition = '2021'\n",
    );
    write(root, "hdep/src/lib.rs", "pub fn v() -> u32 { 1 }\n");
    write(
        root,
        "app/Cargo.toml",
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2021'\n\
         [target.'cfg(target_arch = \"x86_64\")'.build-dependencies]\nhdep = { path = '../hdep' }\n",
    );
    write(root, "app/build.rs", "fn main() { let _ = hdep::v(); }\n");
    write(root, "app/src/lib.rs", "#[test]\nfn ok() {}\n");
    write(
        root,
        ".cargo/config.toml",
        "[build]\ntarget = 'aarch64-unknown-linux-gnu'\n",
    );
    write(
        root,
        "fastgate.toml",
        "[rust.test.profile.package.hdep]\nopt-level = 3\n\
         [target.app]\nrunner = 'rust'\npackages = ['app']\nlib = true\n",
    );
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(lock.success());
    let home = sample.home.path().join("fastgate=fixture");
    let _ = fixture::run(root, &home, &["run", "--json", "app"], &[("PATH", &path)]);
    let recorded = fs::read_to_string(&meta_calls).unwrap();
    assert!(
        recorded.contains("--filter-platform aarch64-unknown-linux-gnu")
            && recorded.matches("--filter-platform ").count() >= 2,
        "expected both target and host --filter-platform in metadata call:\n{recorded}"
    );
}
