//! A file that a `[[rule]]` gives to a target counts for it, as the selection decides: through a
//! group, but for the rule's `except`, and only where no boundary holds the file.

use crate::common::{Sample, assert_reused, commit, document, go_seed, stdout, target, write};
use serde_json::Value;
use std::path::Path;

/// `suites` reaches the target of the language in `code`, and the opt-in target `extra`.
const RULES: &str = "
[boundary.tool]
paths = ['tool/**']
[boundary.notes]
paths = ['notes/**']
[target.extra]
boundary = 'notes'
runner = 'command'
command = ['sh', 'notes/read.sh']
selection = 'opt-in'
[group.suites]
reaches = ['code', 'extra']
[[rule]]
paths = ['settings/**', 'tool/**']
except = ['settings/free/**']
owner = 'suites'
";

/// The Rust package or the Go module `code`, whose test reads `paths`, each of which must say `good`.
fn rust(paths: &[&str], shape: impl FnOnce(&Path)) -> Sample {
    let source = format!(
        "#[test]\nfn good() {{\n    for path in {paths:?} {{\n        \
         assert_eq!(std::fs::read_to_string(path).unwrap().trim(), \"good\", \"{{path}}\");\n    }}\n}}\n"
    );
    let sample = Sample::new();
    let dir = sample.dir.path();
    write(
        dir,
        "Cargo.toml",
        "[package]\nname = 'code'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(dir, "src/lib.rs", &source);
    write(dir, ".gitignore", "/target\n");
    crate::common::fixture::lock(dir, "code");
    let target = "[boundary.code_files]\npaths = ['Cargo.*', 'src/**']\n[target.code]\n\
                  boundary = 'code_files'\nrunner = 'rust'\nlib = true\nbudget = '30s'\n";
    finish(sample, target, shape)
}

fn go(paths: &[&str], shape: impl FnOnce(&Path)) -> Sample {
    let quoted: Vec<_> = paths.iter().map(|path| format!("\"../{path}\"")).collect();
    let source = format!(
        "package src\nimport (\"os\"; \"strings\"; \"testing\")\nfunc TestGood(t *testing.T) {{\n\
         for _, path := range []string{{{}}} {{\nsaid, err := os.ReadFile(path)\n\
         if err != nil || strings.TrimSpace(string(said)) != \"good\" {{ t.Fatal(path, string(said), err) }}\n}}\n}}\n",
        quoted.join(", ")
    );
    let sample = go_seed::sample();
    let dir = sample.dir.path();
    write(dir, "go.mod", "module example.test/m\n\ngo 1.24\n");
    write(dir, "src/good_test.go", &source);
    let target = "[boundary.code_files]\npaths = ['go.mod', 'src/**']\n[target.code]\n\
                  boundary = 'code_files'\nrunner = 'go'\n\
                  [target.code.env]\nGOENV = 'off'\nGOFLAGS = ''\nGOTOOLCHAIN = 'local'\n";
    let sample = finish(sample, target, shape);
    go_seed::fill_project(&sample);
    sample
}

fn finish(sample: Sample, target: &str, shape: impl FnOnce(&Path)) -> Sample {
    let dir = sample.dir.path();
    write(dir, "fastgate.toml", &format!("{target}{RULES}"));
    write(
        dir,
        "notes/read.sh",
        "test \"$(cat settings/x.txt)\" = good\n",
    );
    for path in ["settings/x.txt", "settings/free/y.txt", "tool/z.txt"] {
        write(dir, path, "good\n");
    }
    shape(dir);
    commit(dir, "owned files");
    sample
}

/// The exit code of a run of `args`, its report, and the state of the pass of `name`.
fn run(sample: &Sample, name: &str, args: &[&str]) -> (i32, Value, String) {
    let mut command = sample.kept_command();
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    let out = command.args(["run", "--json", "--why"]).args(args).output();
    let (doc, exit) = document(&out.expect("fastgate runs"));
    let state = target(&doc, name)["cache"]["state"].as_str();
    let state = state.unwrap_or_default().to_owned();
    (exit, doc, state)
}

#[track_caller]
fn kept(sample: &Sample, name: &str) {
    let (exit, doc, _) = run(sample, name, &[name]);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &[name]);
}

#[track_caller]
fn passes(sample: &Sample, name: &str) {
    let (exit, doc, state) = run(sample, name, &[name]);
    assert_eq!((exit, state.as_str()), (0, "fresh"), "{doc}");
    kept(sample, name);
}

/// Breaks the file at `path`: the run starts `name`, which fails, and says that its files changed.
#[track_caller]
fn breaks(sample: &Sample, name: &str, path: &str) {
    write(sample.dir.path(), path, "bad\n");
    let (exit, doc, state) = run(sample, name, &[name]);
    assert_eq!((exit, state.as_str()), (1, "fresh"), "{path}: {doc}");
    let changed = target(&doc, name)["cache"]["changed"].to_string();
    let parts = ["\"files\"", "\"declared inputs\""];
    assert!(parts.iter().any(|part| changed.contains(part)), "{doc}");
    write(sample.dir.path(), path, "good\n");
    kept(sample, name);
}

#[track_caller]
fn owned(sample: &Sample) {
    passes(sample, "code");
    for path in ["settings/free/y.txt", "tool/z.txt"] {
        write(sample.dir.path(), path, "bad\n");
        kept(sample, "code");
    }
    breaks(sample, "code", "settings/x.txt");
    // The change picks the target by the same rule, and what it picks does not reuse the old pass.
    write(sample.dir.path(), "settings/x.txt", "bad\n");
    let (exit, doc, state) = run(sample, "code", &["--changed", "HEAD"]);
    assert_eq!((exit, state.as_str()), (1, "fresh"), "{doc}");
    let mut why = sample.kept_command();
    let why = stdout(
        &why.args(["why", "code", "--changed", "HEAD"])
            .output()
            .unwrap(),
    );
    assert!(why.contains("settings/x.txt: rule"), "{why}");
}

#[test]
fn a_file_that_a_rule_gives_to_a_group_reruns_the_groups_rust_target() {
    owned(&rust(&["settings/x.txt"], |_| {}));
}

#[test]
fn a_file_that_a_rule_gives_to_a_group_reruns_the_groups_go_target() {
    owned(&go(&["settings/x.txt"], |_| {}));
}

#[test]
fn a_file_that_a_rule_gives_to_a_group_reruns_an_opt_in_target() {
    let sample = rust(&[], |_| {});
    passes(&sample, "extra");
    breaks(&sample, "extra", "settings/x.txt");
}
