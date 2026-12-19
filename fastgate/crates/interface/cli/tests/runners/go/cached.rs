//! When Go answers a package from its saved result, and what fastgate makes of the answer.

use super::{CONFIG, project, run};
use crate::common::{Sample, code, write};
use serde_json::{Value, json};

/// A package no other test has, so no other test saves its result first.
fn named(name: &str, body: &str) -> Sample {
    project(&format!(
        "package fixture\nimport (\"testing\"; \"time\")\nfunc Test{name}(t *testing.T) {{ {body} }}\nvar _ = time.Now\n"
    ))
}

fn passes(sample: &Sample, args: &[&str]) -> Value {
    let (doc, exit) = run(sample, sample.dir.path(), args, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    doc["targets"][0]["cached_by_go"].clone()
}

#[test]
fn an_unchanged_package_is_not_run_again_at_any_width() {
    let sample = named("Unchanged", "time.Sleep(20 * time.Millisecond)");
    let one = json!({"packages": 1, "cases": 1});
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &[]), one);
    let narrow = CONFIG.replace("threads = 2", "threads = 1");
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), narrow)
        .expect("another width");
    assert_eq!(passes(&sample, &[]), one);
    // Its time is of the first run, and the history holds it once.
    let (times, out) = sample.json(&["times", "go"]);
    assert_eq!(code(&out), 0, "{times}");
    assert_eq!(times["cases"][0]["runs"], 1, "{times}");
}

#[test]
fn a_run_that_reuses_nothing_and_a_rerun_of_one_case_are_real_runs() {
    let sample = named("Real", "");
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &["--no-cache"]), Value::Null);
    let one = ["--case", "example.test/fixture TestReal"];
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_ne!(passes(&sample, &[]), Value::Null);
}

#[test]
fn a_changed_package_runs_and_the_others_do_not() {
    let sample = named("Leaf", "");
    let dir = sample.dir.path();
    let other = "package other\nimport \"testing\"\nfunc TestOther(t *testing.T) {}\n";
    write(dir, "other/other_test.go", other);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    write(
        dir,
        "other/other_test.go",
        &other.replace("{}", "{ t.Fatal() }"),
    );
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
}

#[test]
fn a_saved_time_over_the_budget_is_measured_again() {
    let sample = named("Slow", "time.Sleep(60 * time.Millisecond)");
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_ne!(passes(&sample, &[]), Value::Null);
    let tight = CONFIG.replace("threads = 2", "threads = 2\nbudget = '30ms'");
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), tight)
        .expect("a lower budget");
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_ne!(exit, 0, "{doc}");
    assert!(doc["targets"][0]["cached_by_go"].is_null(), "{doc}");
    assert!(
        doc["diagnostics"].to_string().contains("over their budget"),
        "{doc}"
    );
}

#[test]
fn external_service_state_bypasses_go_results_but_keeps_the_build_cache() {
    check_service(false);
}

#[test]
fn a_new_image_id_cannot_take_a_go_result_from_the_previous_image() {
    check_service(true);
}

fn check_service(declared: bool) {
    use crate::common::fixture;
    use std::fs;

    let tools = tempfile::tempdir().unwrap();
    let folder = tools.path();
    let step = fixture::container_step(folder);
    let calls = folder.join("calls");
    let path = fixture::shim(
        folder,
        "go",
        &format!("echo \"$*\" >> '{}'", calls.display()),
    );
    let path = format!("{}:{path}", folder.display());
    let sample = service_project(folder, &step, declared);
    let check = || service_run(&sample, &path);
    let (doc, exit) = check();
    assert_eq!(exit, 0, "{doc}");
    let cache = doc["targets"][0]["cache"].to_string();
    if declared {
        let (warm, exit) = check();
        assert_eq!(exit, 0);
        let target = &warm["targets"][0];
        assert!(!target["reused"].is_null(), "{}", target["cache"]);
    } else {
        assert!(cache.contains("docker"), "{cache}");
    }
    fs::write(folder.join("image"), "bad").unwrap();
    let (doc, exit) = check();
    assert_eq!(fs::read_to_string(folder.join("response")).unwrap(), "bad");
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert_fresh_tests(&fs::read_to_string(calls).unwrap());
}

fn service_project(folder: &std::path::Path, step: &str, declared: bool) -> Sample {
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
    let images = if declared {
        "container-images = ['fixture:1']"
    } else {
        ""
    };
    let target = CONFIG.replace(
        "[target.go]",
        &format!("[target.go]\nneeds = ['service']\n{images}"),
    );
    crate::common::write_project(dir.join("fastgate.toml"), format!("{step}{target}")).unwrap();
    crate::common::commit(dir, "require a service");
    sample
}

fn service_run(sample: &Sample, path: &str) -> (Value, i32) {
    let cache = super::seed::suite_cache().map(|dir| ("GOCACHE", dir));
    let out = sample
        .kept_command()
        .args(["run", "go", "--json"])
        .env_remove("GOFLAGS")
        .env_remove("GOCACHE")
        .env_remove("GOCACHEPROG")
        .envs(cache)
        .env("PATH", path)
        .output()
        .unwrap();
    crate::common::document(&out)
}

fn assert_fresh_tests(log: &str) {
    let tests: Vec<_> = log
        .lines()
        .filter(|call| call.starts_with("test "))
        .collect();
    assert_eq!(tests.len(), 2, "{log}");
    for args in tests {
        let flags: Vec<_> = args.split_whitespace().collect();
        assert!(
            flags.contains(&"-count=1") && !flags.contains(&"-a"),
            "{args}"
        );
    }
}
