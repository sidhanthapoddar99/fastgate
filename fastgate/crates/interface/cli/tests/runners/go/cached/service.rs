//! A setup client can change a service without a change in the checkout.

use super::{CONFIG, Sample, Value, project};
use crate::common::fixture;
use std::fs;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Native,
    Image,
    Early,
    NoStore,
    Filtered,
    Direct,
    Script,
    ImageScript,
    PerFile,
}

#[test]
fn external_service_state_bypasses_go_results_but_keeps_the_build_cache() {
    check_service(Mode::Native);
}

#[test]
fn a_new_image_id_cannot_take_a_go_result_from_the_previous_image() {
    check_service(Mode::Image);
}

#[test]
fn service_guard_before_go_inspection() {
    check_service(Mode::Early);
}

#[test]
fn service_guard_without_a_verdict_store() {
    check_service(Mode::NoStore);
}

#[test]
fn service_guard_on_a_direct_command() {
    check_service(Mode::Direct);
}

#[test]
fn service_guard_in_a_script() {
    check_service(Mode::Script);
}

#[test]
fn service_guard_keeps_inherited_flags_when_an_image_script_runs_fresh() {
    check_service(Mode::ImageScript);
}

#[test]
fn service_guard_in_a_per_file_script() {
    check_service(Mode::PerFile);
}

#[test]
fn service_guard_on_a_filtered_service() {
    check_service(Mode::Filtered);
}

fn check_service(mode: Mode) {
    let tools = tempfile::tempdir().unwrap();
    let folder = tools.path();
    let mut step = fixture::container_step(folder);
    if mode == Mode::Early {
        step.push_str("env = { PATH = '/usr/bin:/bin' }\n");
    }
    let calls = folder.join("calls");
    let path = fixture::shim(
        folder,
        "go",
        &format!("echo \"$* $GOFLAGS\" >> '{}'", calls.display()),
    );
    let path = format!("{}:{path}", folder.display());
    let sample = service_project(folder, &step, mode);
    if mode == Mode::NoStore {
        block_store(&sample);
    }
    let check = || service_run(&sample, &path, mode);
    prime_service(mode, check);
    fs::write(folder.join("image"), "bad").unwrap();
    let (doc, exit) = check();
    assert_eq!(fs::read_to_string(folder.join("response")).unwrap(), "bad");
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert_fresh_tests(&fs::read_to_string(calls).unwrap(), mode);
}

fn prime_service(mode: Mode, check: impl Fn() -> (Value, i32)) {
    let (doc, exit) = check();
    assert_eq!(exit, 0, "{doc}");
    let cache = doc["targets"][0]["cache"].to_string();
    if matches!(mode, Mode::Image | Mode::ImageScript) {
        let (warm, exit) = check();
        assert_eq!(exit, 0);
        let target = &warm["targets"][0];
        assert!(!target["reused"].is_null(), "{}", target["cache"]);
    } else if mode == Mode::Early {
        assert!(cache.contains("PATH"), "{cache}");
    } else if !matches!(mode, Mode::NoStore | Mode::Filtered) {
        assert!(cache.contains("docker"), "{cache}");
    }
}

fn service_project(folder: &std::path::Path, step: &str, mode: Mode) -> Sample {
    let sample = project(&format!(
        r#"package fixture
import ("os"; "testing")
func TestService(t *testing.T) {{
    body, err := os.ReadFile("{}")
    if err != nil || string(body) != "good" {{ t.Fatal("bad service", err) }}
}}
"#,
        folder.join("response").display()
    ));
    let dir = sample.dir.path();
    let target = service_target(mode);
    if matches!(mode, Mode::Script | Mode::ImageScript | Mode::PerFile) {
        fs::write(dir.join("check.sh"), "exec go test ./...\n").unwrap();
    }
    crate::common::write_project(dir.join("fastgate.toml"), format!("{step}{target}")).unwrap();
    crate::common::commit(dir, "require a service");
    sample
}

fn service_target(mode: Mode) -> String {
    let command = match mode {
        Mode::Direct => "command = ['go', 'test', './...']",
        Mode::Script | Mode::ImageScript => "command = ['sh', 'check.sh']",
        Mode::PerFile => {
            "per-file = { files = ['fixture_test.go'], command = ['sh', 'check.sh', '{file}'] }"
        }
        _ => "",
    };
    let images = if matches!(mode, Mode::Image | Mode::ImageScript) {
        "container-images = ['fixture:1']"
    } else {
        ""
    };
    let common = format!("[target.go]\nneeds = ['service']\n{images}");
    if command.is_empty() {
        return CONFIG.replace("[target.go]", &common);
    }
    let flags = if mode == Mode::ImageScript {
        ""
    } else {
        "GOFLAGS = '-p=2 -short',"
    };
    format!(
        "{common}\nrunner = 'command'\n{command}\nenv = {{ {flags} GOENV = 'off', GOTOOLCHAIN = 'local' }}\n"
    )
}

fn service_run(sample: &Sample, path: &str, mode: Mode) -> (Value, i32) {
    let cache =
        crate::common::go_seed::cache_of(sample.home.path(), &crate::common::go_seed::Library::ALL);
    let out = sample
        .kept_command()
        .args(["run", "go", "--json"])
        .args(if mode == Mode::Filtered {
            &["--filter", "Serv"][..]
        } else {
            &[]
        })
        .env_remove("GOFLAGS")
        .envs((mode == Mode::ImageScript).then_some(("GOFLAGS", "-p=2 -short")))
        .env_remove("GOCACHE")
        .env_remove("GOCACHEPROG")
        .env("GOCACHE", cache)
        .env("PATH", path)
        .output()
        .unwrap();
    crate::common::document(&out)
}

fn assert_fresh_tests(log: &str, mode: Mode) {
    let tests: Vec<_> = log
        .lines()
        .filter(|call| call.starts_with("test "))
        .collect();
    assert_eq!(tests.len(), 2, "{log}");
    for args in tests {
        let flags: Vec<_> = args.split_whitespace().collect();
        if matches!(
            mode,
            Mode::Script | Mode::ImageScript | Mode::Direct | Mode::PerFile
        ) {
            assert!(flags.contains(&"-short"), "{args}");
        }
        assert!(
            flags.contains(&"-count=1") && !flags.contains(&"-a"),
            "{args}"
        );
    }
}

fn block_store(sample: &Sample) {
    use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
    let git = sample.dir.path().join(".git").canonicalize().unwrap();
    let id = ProjectId::from_git_common_dir(&git);
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    let dir = home.cache_dir(CacheShare::Results, &id).unwrap().0;
    fs::write(dir.join("ordinary-v2"), "occupied").unwrap();
}

mod defaults;
