//! A setup client can change a service without a change in the checkout.

use super::{Sample, Value, project};
use crate::common::fixture;
use std::fs;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Native,
    Image,
    Script,
    ImageScript,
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
fn service_guard_in_a_script() {
    check_service(Mode::Script);
}

#[test]
fn service_guard_keeps_inherited_flags_when_an_image_script_runs_fresh() {
    check_service(Mode::ImageScript);
}

fn check_service(mode: Mode) {
    let tools = tempfile::tempdir().unwrap();
    let folder = tools.path();
    let _ = fixture::container_step(folder);
    let calls = folder.join("calls");
    let path = fixture::shim(
        folder,
        "go",
        &format!("echo \"$* $GOFLAGS\" >> '{}'", calls.display()),
    );
    let path = format!("{}:{path}", folder.display());
    let sample = service_project(folder, mode);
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
    } else {
        assert!(cache.contains("docker"), "{cache}");
    }
}

fn service_project(folder: &std::path::Path, mode: Mode) -> Sample {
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
    let _ = fs::remove_file(dir.join("fastgate.toml"));
    let _ = fs::remove_dir_all(dir.join(".fastgate"));
    if matches!(mode, Mode::Script | Mode::ImageScript) {
        fs::write(dir.join("check.sh"), "exec go test ./...\n").unwrap();
    }
    crate::common::write(dir, ".fastgate/fastgate.yaml", "");
    crate::common::write(
        dir,
        ".fastgate/resources/service.yaml",
        &format!(
            "services:\n  main:\n    run: ['{}/docker', run, 'fixture:1']\n    \
             refresh: ['{}/docker', run, 'fixture:1']\n    reads: []\n    cleanup: ['true']\n",
            folder.display(),
            folder.display()
        ),
    );
    crate::common::write(dir, ".fastgate/boundaries/fixture.yaml", &service_target(mode));
    crate::common::commit(dir, "require a service");
    sample
}

fn service_target(mode: Mode) -> String {
    let images = if matches!(mode, Mode::Image | Mode::ImageScript) {
        "    container-images: ['fixture:1']\n"
    } else {
        ""
    };
    if matches!(mode, Mode::Native | Mode::Image) {
        return format!(
            "paths: ['**']\nlanguage: go\ntest:\n  go:\n    resources: [service.main]\n{images}"
        );
    }
    let flags = if mode == Mode::ImageScript {
        ""
    } else {
        "      GOFLAGS: '-p=2 -short'\n"
    };
    format!(
        "paths: ['**']\ncustom:\n  go:\n    type: test\n    resources: [service.main]\n    \
         run: [sh, check.sh]\n    reads: ['**']\n{images}    env:\n{flags}      \
         GOENV: 'off'\n      GOTOOLCHAIN: local\n"
    )
}

fn service_run(sample: &Sample, path: &str, mode: Mode) -> (Value, i32) {
    let cache =
        crate::common::go_seed::cache_of(sample.home.path(), &crate::common::go_seed::Library::ALL);
    let out = sample
        .kept_command()
        .args(["run", "fixture.go", "--json"])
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
        if matches!(mode, Mode::Script | Mode::ImageScript) {
            assert!(flags.contains(&"-short"), "{args}");
        }
        assert!(
            flags.contains(&"-count=1") && !flags.contains(&"-a"),
            "{args}"
        );
    }
}

mod defaults;
