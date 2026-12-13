//! Real Go test inventory and results through the guarded CLI.

use crate::common::{Sample, code, fixture, git, stdout, write};
use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

mod seed;

const CONFIG: &str = "
[target.go]
runner = 'go'
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";

/// What `fastgate check` says of a target that builds with trimmed paths.
const TRIMMED: &str = "Go builds `go` with -trimpath";

fn project(test: &str) -> Sample {
    let home = tempfile::tempdir().expect("Go cache home on disk");
    let sample = Sample::with_home(home);
    let dir = sample.dir.path();
    fs::write(dir.join("fastgate.toml"), CONFIG).expect("config");
    write(dir, "go.mod", "module example.test/fixture\n\ngo 1.24\n");
    fs::write(dir.join("fixture_test.go"), test).expect("test");
    git(dir, &["add", "fastgate.toml", "go.mod", "fixture_test.go"]);
    git(dir, &["commit", "-qm", "Go fixture"]);
    sample
}

fn run(sample: &Sample, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    run_with_cache(sample, dir, args, env, seed::suite_cache().as_deref())
}

fn run_with_cache(
    sample: &Sample,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    cache: Option<&Path>,
) -> (Value, i32) {
    let command = ["run", "go", "--json", "--why"]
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
    seed::prepare_private(|| initialise_project_cache(&sample));
    let (doc, exit) = run_with_cache(&sample, dir, &["--case", name], &[], None);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1);
    assert!(cache_reason(&doc).contains("shared fastgate home cache"));
    assert!(project_cache(&sample).join("README").is_file());
    let (times, out) = sample.json(&["times", "go"]);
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
    fs::read_dir(cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("go")
}

fn initialise_project_cache(sample: &Sample) -> PathBuf {
    let git = sample.dir.path().join(".git").canonicalize().unwrap();
    let project = ProjectId::from_git_common_dir(&git);
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .expect("initialise the private Go fixture home");
    home.cache_dir(CacheShare::Go, &project).unwrap().0
}

/// Go keys a package by the files of its own folder, and its assembly can read a header elsewhere.
#[test]
fn only_a_run_that_reuses_nothing_asks_for_such_a_package_and_compiles_it_again() {
    let test = "package limit\nimport \"testing\"\nfunc TestLimit(t *testing.T) { if Limit() != 10 { t.Fatal(Limit()) } }\n";
    let sample = project("package fixture\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n");
    let dir = sample.dir.path();
    for folder in ["limit", "include"] {
        fs::create_dir(dir.join(folder)).unwrap();
    }
    let assembly = |load: &str| {
        format!(
            "#include \"textflag.h\"\n#include \"../include/limit.h\"\nTEXT ·Limit(SB), NOSPLIT, $0-8\n{load}\n\tRET\n"
        )
    };
    for (file, text) in [
        ("include/limit.h", "#define LIMIT 10\n"),
        ("limit/limit.go", "package limit\n\nfunc Limit() int64\n"),
        ("limit/limit_amd64.s", &assembly("\tMOVQ $LIMIT, ret+0(FP)")),
        (
            "limit/limit_arm64.s",
            &assembly("\tMOVD $LIMIT, R0\n\tMOVD R0, ret+0(FP)"),
        ),
        ("limit/limit_test.go", test),
    ] {
        fs::write(dir.join(file), text).unwrap();
    }
    // A `go` that notes each call and then runs the real one.
    let tools = tempfile::tempdir().unwrap();
    let calls = tools.path().join("calls");
    let path = fixture::shim(
        tools.path(),
        "go",
        &format!("echo \"$*\" >> '{}'", calls.display()),
    );
    seed::prepare_private(|| initialise_project_cache(&sample));
    let go = |args: &[&str]| {
        let _ = fs::remove_file(&calls);
        let (doc, exit) = run_with_cache(&sample, dir, args, &[("PATH", &path)], None);
        let calls = fs::read_to_string(&calls).unwrap();
        (
            exit,
            calls.lines().map(str::to_owned).collect::<Vec<_>>(),
            doc,
        )
    };
    let words = "-p=2 -parallel=2 -trimpath";
    let plain = ["-list=^(Test|Example|Fuzz) ./...", "-run=. ./..."];
    let (exit, asked, doc) = go(&[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        asked,
        plain.map(|end| format!("test -json -count=1 {words} {end}"))
    );
    fs::write(dir.join("include/limit.h"), "#define LIMIT 99\n").unwrap();
    let (exit, asked, doc) = go(&["--no-cache"]);
    assert_eq!(exit, 1, "{doc}");
    assert!(asked[0].starts_with("list -deps -test "), "{asked:?}");
    let again = plain.map(|end| format!("test -json -count=1 -p=2 -parallel=2 -a -trimpath {end}"));
    assert_eq!(asked[1..], again);
    // A project can say the same for every run.
    let config = fs::read_to_string(dir.join("fastgate.toml")).unwrap();
    let off = format!("[cache]\nreuse = false\n{config}");
    fs::write(dir.join("fastgate.toml"), off).unwrap();
    let (exit, asked, doc) = go(&[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(asked[1..], again);
    fs::write(dir.join("fastgate.toml"), config).unwrap();
    // Without such a package the build cache is right, so nothing is compiled again.
    fs::remove_dir_all(dir.join("limit")).unwrap();
    let (exit, asked, doc) = go(&["--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        asked[1..].iter().all(|call| !call.contains(" -a ")),
        "{asked:?}"
    );
}

#[test]
fn go_respects_the_inherited_cache_and_filters_by_substring() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestKeep(t *testing.T) {}\nfunc TestDrop(t *testing.T) { t.Fatal(\"excluded test ran\") }\n",
    );
    let cache = sample.home.path().join("custom-go-cache");
    seed::prepare_private(|| cache.clone());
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

#[test]
fn inventory_cannot_pass_when_go_suppresses_a_listed_case() {
    let sample =
        project("package fixture\nimport \"testing\"\nfunc TestMissing(t *testing.T) {}\n");
    let config = CONFIG.replace("GOFLAGS = ''", "GOFLAGS = '-skip=^TestMissing$'");
    fs::write(sample.dir.path().join("fastgate.toml"), config).expect("test selection");
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
}

#[test]
fn a_go_build_failure_fails_the_target() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestBroken(t *testing.T) { missing() }\n",
    );
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
    assert_eq!(doc["cases"]["selected"], 0, "{doc}");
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

    let off = CONFIG.replace("[target.go.env]", "trimpath = false\n[target.go.env]");
    fs::write(dir.join("fastgate.toml"), off).expect("opt out of trimming");
    let checked = sample.run(&["check", "--json"]);
    assert_eq!(code(&checked), 0, "{}", stdout(&checked));
    assert!(!stdout(&checked).contains(TRIMMED));
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        cache_reason(&doc).contains("Go trimpath is disabled by the target's trimpath setting")
    );
}

#[test]
fn go_honours_trimpath_from_target_and_inherited_goflags() {
    let sample = source_path_project();
    let dir = sample.dir.path();
    let config = dir.join("fastgate.toml");
    let inherit = CONFIG.replace("GOFLAGS = ''", "");
    fs::write(&config, inherit).expect("inherit GOFLAGS");
    let (doc, exit) = run(&sample, dir, &[], &[("GOFLAGS", "-trimpath=false")]);
    assert_eq!(exit, 0, "{doc}");
    assert!(cache_reason(&doc).contains("Go trimpath is disabled by inherited GOFLAGS"));

    let target = CONFIG.replace("GOFLAGS = ''", "GOFLAGS = '-trimpath=false'");
    fs::write(config, target).expect("set target GOFLAGS");
    let (doc, exit) = run(&sample, dir, &[], &[("GOFLAGS", "-trimpath")]);
    assert_eq!(exit, 0, "{doc}");
    assert!(cache_reason(&doc).contains("Go trimpath is disabled by target GOFLAGS"));
}

#[test]
fn a_go_case_that_skips_cannot_pass() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestSkipped(t *testing.T) { t.Skip(\"fixture\") }\n",
    );
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
}

#[test]
fn a_go_testmain_exit_without_a_failed_case_cannot_pass() {
    let sample = project(
        r#"
package fixture

import (
    "flag"
    "os"
    "testing"
)

func TestMain(m *testing.M) {
    flag.Parse()
    if flag.Lookup("test.list").Value.String() != "" {
        os.Exit(m.Run())
    }
    os.Exit(1)
}

func TestNever(t *testing.T) {}
"#,
    );
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("failed without a failed case"),
        "{doc}"
    );
}
