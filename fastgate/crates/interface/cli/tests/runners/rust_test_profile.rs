//! Real Cargo reports the profile fastgate passes for native tests and doctests.

use crate::common::{Sample, code, fixture, stderr, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;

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
        let home = self.sample.home.path().join("fastgate");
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

    fn generated(&self, kind: &str) -> String {
        fs::read_to_string(self.tools.path().join(format!("{kind}.toml"))).unwrap()
    }

    fn artifacts(&self) -> Vec<Value> {
        fs::read_to_string(self.tools.path().join("build.json"))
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
        if [ -n "$config" ]; then cp "$config" '{path}'/"$kind.toml"; fi
        echo "$*" >> '{path}'/"$kind.calls"
        "$real" "$@" > '{path}'/"$kind.output"
        status=$?
        cat '{path}'/"$kind.output"
        cp '{path}'/"$kind.output" '{path}'/"$kind.json"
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
        ["*", "profile-main:0.1.0"]
    );
    let artifacts = workspace.artifacts();
    assert!(
        artifacts
            .iter()
            .any(|row| row["target"]["name"] == "profile_helper")
    );
    assert_eq!(
        artifacts
            .iter()
            .filter(|row| row["profile"]["test"] == true)
            .count(),
        2
    );
    for row in &artifacts {
        assert_profile(row, "0", 0);
    }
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
    assert!(!release.tools.path().join("build.toml").exists());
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
