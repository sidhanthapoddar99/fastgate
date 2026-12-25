//! Real Go test inventory and results through the guarded CLI.

use crate::common::go_seed::{self, Library};
use crate::common::{Sample, code, commit, fixture, git, stdout, write};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

mod cached;
mod cases;
mod crashed;
mod folders;
mod headers;
mod probes;
mod rests;
mod reuse;
mod seeded;
mod stale;
mod worktrees;

/// The boundary `go`, whose one check is `go.unit`. Its variables keep this machine's own settings
/// of Go out.
const GO: &str = "\
language: go
paths: ['**']
parallel: true
env: { GOENV: 'off', GOFLAGS: '', GOTOOLCHAIN: local }
test: { unit: {} }
";

/// [`GO`] in the form of `fastgate.toml`, for what only that form has.
const OLD: &str = "
[target.go]
runner = 'go'
parallel = true
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";

/// What `fastgate check` says of a check that builds with trimmed paths.
const TRIMMED: &str = "Go builds `go.unit` with -trimpath";

/// Makes this boundary `go` the whole config.
fn config(sample: &Sample, boundary: &str) {
    sample.config(&[("boundaries/go.yaml", boundary)]);
}

fn project(test: &str) -> Sample {
    let sample = go_seed::sample();
    config(&sample, GO);
    committed(sample, test)
}

/// [`project`] with this `fastgate.toml`.
fn old_project(test: &str, text: &str) -> Sample {
    let sample = go_seed::sample();
    let file = sample.dir.path().join("fastgate.toml");
    crate::common::write_project(file, text).expect("config");
    committed(sample, test)
}

fn committed(sample: Sample, test: &str) -> Sample {
    let dir = sample.dir.path();
    write(dir, "go.mod", "module example.test/fixture\n\ngo 1.24\n");
    fs::write(dir.join("fixture_test.go"), test).expect("test");
    commit(dir, "Go fixture");
    sample
}

fn run(sample: &Sample, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    run_with_cache(
        sample,
        dir,
        args,
        env,
        Some(&go_seed::cache(sample.home.path())),
    )
}

fn run_with_cache(
    sample: &Sample,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    cache: Option<&Path>,
) -> (Value, i32) {
    let command = ["run", "go.unit", "--json", "--why"]
        .into_iter()
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    let (mut fastgate, _runtime) = fixture::command(dir, &sample.home.path().join("fastgate"));
    fastgate
        .env_remove("GOCACHE")
        .env_remove("GOCACHEPROG")
        .env_remove("GOFLAGS");
    if let Some(cache) = cache {
        fastgate.env("GOCACHE", cache);
    }
    let out = fastgate
        .args(&command)
        .envs(env.iter().copied())
        .output()
        .expect("run fastgate");
    let doc = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", stdout(&out)));
    (doc, code(&out))
}

#[test]
fn go_failure_output_keeps_stderr_and_reports_capture_overflow() {
    let sample = project(
        r#"package fixture
import ("fmt"; "os"; "strings"; "testing")
func TestBroken(t *testing.T) {
    fmt.Fprintln(os.Stderr, "go-stderr-only")
    fmt.Fprintln(os.Stderr, strings.Repeat("x", 9*1024))
    t.Fail()
}"#,
    );
    let (doc, exit) = run(&sample, sample.dir.path(), &["--no-fail-fast"], &[]);
    assert_eq!(exit, 1, "{doc}");
    let details = &doc["failure_output"];
    let text = details["cases"][0]["text"].as_str().unwrap();
    let dropped = details["bytes_dropped"].as_u64().unwrap();
    let log = fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
    assert!(text.contains("go-stderr-only"));
    assert!(!text.contains("bytes dropped"));
    assert!(dropped > 0);
    assert!(log.contains("go-stderr-only"));
    assert!(log.contains(&format!("{dropped} bytes dropped")));
}

#[test]
fn discovers_go_and_selects_an_exact_case_in_one_package() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestSame(t *testing.T) { t.Run(\"subtest\", func(t *testing.T) {}) }\n",
    );
    let dir = sample.dir.path();
    let other = dir.join("other");
    fs::create_dir(&other).expect("second package");
    fs::write(
        other.join("other_test.go"),
        "package other\nimport \"testing\"\nfunc TestSame(t *testing.T) { t.Fatal(\"wrong package\") }\n",
    )
    .expect("test in other package");
    git(dir, &["add", "other/other_test.go"]);
    git(dir, &["commit", "-qm", "Second Go package"]);
    let checked = sample.run(&["check", "--json"]);
    assert_eq!(code(&checked), 0, "{}", stdout(&checked));
    assert!(stdout(&checked).contains(TRIMMED), "{}", stdout(&checked));
    let name = "example.test/fixture TestSame";
    go_seed::fill_project(&sample);
    let before = crate::common::build_notes::own_names(dir, &[]);
    let (doc, exit) = run_with_cache(&sample, dir, &["--case", name], &[], None);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1);
    assert!(cache_reason(&doc).contains("shared fastgate home cache"));
    let own = crate::common::build_notes::own_names(dir, &[]);
    assert_eq!(own, before, "no file of fastgate's own in the project");
    assert!(project_cache(&sample).join("README").is_file());
    let (times, out) = sample.json(&["times", "go.unit"]);
    assert_eq!(code(&out), 0, "{times}");
    assert_eq!(times["cases"][0]["case_id"], name);
}

fn cache_reason(doc: &Value) -> &str {
    doc["targets"][0]["build_cache"]
        .as_str()
        .expect("cache explanation")
}

fn project_cache(sample: &Sample) -> PathBuf {
    let cache = sample.home.path().join("fastgate/cache");
    let mut projects = fs::read_dir(cache).unwrap().flatten().map(|it| it.path());
    let project = projects.find(|path| path.is_dir());
    project.expect("the project's cache").join("go")
}

#[test]
fn go_respects_the_inherited_cache_and_filters_by_substring() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestKeep(t *testing.T) {}\nfunc TestDrop(t *testing.T) { t.Fatal(\"excluded test ran\") }\n",
    );
    let cache = sample.home.path().join("custom-go-cache");
    go_seed::fill_private(&cache);
    let (doc, exit) = run_with_cache(
        &sample,
        sample.dir.path(),
        &["--filter", "Keep"],
        &[("GOCACHE", cache.to_str().expect("cache path"))],
        None,
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1);
    assert!(cache_reason(&doc).contains("inherited GOCACHE"));
    assert!(cache.join("README").is_file());
}

const SOURCE_PATH_TEST: &str = r#"
package fixture

import (
    "os"
    "path/filepath"
    "runtime"
    "testing"
)

func TestSourcePath(t *testing.T) {
    _, file, _, ok := runtime.Caller(0)
    if !ok {
        t.Fatal("no caller")
    }
    if _, err := os.ReadFile(filepath.Join(filepath.Dir(file), "testdata", "input.txt")); err != nil {
        t.Fatal(err)
    }
}
"#;

fn source_path_project() -> Sample {
    let sample = project(SOURCE_PATH_TEST);
    let data = sample.dir.path().join("testdata");
    fs::create_dir(&data).expect("testdata folder");
    fs::write(data.join("input.txt"), "fixture").expect("fixture file");
    sample
}

#[test]
fn go_trimpath_setting_preserves_runtime_caller_paths() {
    let sample = source_path_project();
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(cache_reason(&doc).contains("Go trimpath is enabled by the fastgate default"));

    let off = ("languages/go.yaml", "trimpath: false\n");
    sample.config(&[("boundaries/go.yaml", GO), off]);
    let checked = sample.run(&["check", "--json"]);
    assert_eq!(code(&checked), 0, "{}", stdout(&checked));
    assert!(!stdout(&checked).contains(TRIMMED));
    go_seed::cache_of(sample.home.path(), &[Library::Ordinary]);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        cache_reason(&doc).contains("Go trimpath is disabled by the target's trimpath setting")
    );
}

#[test]
fn go_honours_trimpath_from_inherited_goflags() {
    let sample = source_path_project();
    let dir = sample.dir.path();
    config(&sample, &GO.replace("GOFLAGS: '', ", ""));
    go_seed::cache_of(sample.home.path(), &[Library::Ordinary]);
    let (doc, exit) = run(&sample, dir, &[], &[("GOFLAGS", "-trimpath=false")]);
    assert_eq!(exit, 0, "{doc}");
    assert!(cache_reason(&doc).contains("Go trimpath is disabled by inherited GOFLAGS"));
}
