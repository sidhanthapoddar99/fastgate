//! A folder that a link leads to counts to the end for a target, so a link inside it counts too, and
//! a circle of links ends.

use crate::common::{Sample, assert_reused, commit, document, go_seed, target, write};
use serde_json::Value;
use std::os::unix::fs::symlink;
use std::path::Path;

/// The check of each project here.
const CHECK: &str = "code.unit";
const RUST: &str = "language: rust\npaths: ['Cargo.*', 'src/**']\nlint: false\nformat: false\n\
                    typecheck: false\ntest:\n  unit:\n    programs: [lib]\n    case-limit: 30s\n";
const GO: &str = "language: go\npaths: [go.mod, 'src/**']\nlint: false\nformat: false\n\
                  typecheck: false\ntest:\n  unit:\n    \
                  env: { GOENV: 'off', GOFLAGS: '', GOTOOLCHAIN: local }\n";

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
    finish(sample, RUST, shape)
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
    let sample = finish(sample, GO, shape);
    go_seed::fill_project(&sample);
    sample
}

fn finish(sample: Sample, code: &str, shape: impl FnOnce(&Path)) -> Sample {
    let dir = sample.dir.path();
    sample.config(&[("boundaries/code.yaml", code)]);
    shape(dir);
    commit(dir, "linked files");
    sample
}

/// The exit code of a run, its report, and the state of its pass.
fn run(sample: &Sample) -> (i32, Value, String) {
    let mut command = sample.kept_command();
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    let out = command.args(["run", "--json", "--why", CHECK]).output();
    let (doc, exit) = document(&out.expect("fastgate runs"));
    let state = target(&doc, CHECK)["cache"]["state"].as_str();
    let state = state.unwrap_or_default().to_owned();
    (exit, doc, state)
}

#[track_caller]
fn kept(sample: &Sample) {
    let (exit, doc, _) = run(sample);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &[CHECK]);
}

#[track_caller]
fn passes(sample: &Sample) {
    let (exit, doc, state) = run(sample);
    assert_eq!((exit, state.as_str()), (0, "fresh"), "{doc}");
    kept(sample);
}

/// Breaks the file at `path`: the run starts the check, which fails, and says that its files changed.
#[track_caller]
fn breaks(sample: &Sample, path: &str) {
    write(sample.dir.path(), path, "bad\n");
    let (exit, doc, state) = run(sample);
    assert_eq!((exit, state.as_str()), (1, "fresh"), "{path}: {doc}");
    let changed = target(&doc, CHECK)["cache"]["changed"].to_string();
    let parts = ["\"files\"", "\"declared inputs\""];
    assert!(parts.iter().any(|part| changed.contains(part)), "{doc}");
    write(sample.dir.path(), path, "good\n");
    kept(sample);
}

/// `src/pages` leads to `kit`, `kit/more` on to `far`, and `far/back` to `kit` again.
fn chain(dir: &Path) {
    for path in ["kit/near.txt", "far/deep.txt", "other/deep.txt"] {
        write(dir, path, "good\n");
    }
    symlink("../kit", dir.join("src/pages")).unwrap();
    symlink("../far", dir.join("kit/more")).unwrap();
    symlink("../kit", dir.join("far/back")).unwrap();
    symlink("../other/deep.txt", dir.join("far/file.txt")).unwrap();
}

const CHAIN: [&str; 3] = [
    "src/pages/near.txt",
    "src/pages/more/deep.txt",
    "src/pages/more/file.txt",
];

#[track_caller]
fn followed(sample: &Sample) {
    passes(sample);
    for path in ["kit/near.txt", "far/deep.txt", "other/deep.txt"] {
        breaks(sample, path);
    }
    // The second link leads elsewhere, to files of the same names and bytes.
    let dir = sample.dir.path();
    write(dir, "copy/deep.txt", "good\n");
    symlink("../other/deep.txt", dir.join("copy/file.txt")).unwrap();
    std::fs::remove_file(dir.join("kit/more")).unwrap();
    symlink("../copy", dir.join("kit/more")).unwrap();
    passes(sample);
    breaks(sample, "copy/deep.txt");
}

#[test]
fn a_rust_target_counts_what_a_chain_and_a_circle_of_links_leads_to() {
    followed(&rust(&CHAIN, chain));
}

/// A link to the checkout's top leads to every file of it.
#[test]
fn a_target_counts_what_a_link_to_the_top_leads_to() {
    let sample = rust(&["src/top/free.txt"], |dir| {
        write(dir, "free.txt", "good\n");
        symlink("..", dir.join("src/top")).unwrap();
    });
    passes(&sample);
    breaks(&sample, "free.txt");
}

#[test]
fn a_go_target_counts_what_a_chain_and_a_circle_of_links_leads_to() {
    followed(&go(&CHAIN, chain));
}
