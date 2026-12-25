//! A file that a `[[rule]]` gives to a target counts for it, as the selection decides: through a
//! group, but for the rule's `except`, and only where no boundary holds the file. A folder that a
//! link leads to counts to the end, so a link inside it counts too, and a circle of links ends.

use crate::common::{Sample, assert_reused, commit, document, go_seed, stdout, target, write};
use serde_json::Value;
use std::os::unix::fs::symlink;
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
    assert!(why.contains("settings/x.txt: `settings/**`"), "{why}");
}

#[test]
fn a_file_that_a_rule_gives_to_a_group_reruns_the_groups_rust_target() {
    let sample = rust(&["settings/x.txt"], |_| {});
    owned(&sample);
    // An opt-in target of the group gets the file by the same rule.
    write(sample.dir.path(), "settings/x.txt", "good\n");
    passes(&sample, "extra");
    breaks(&sample, "extra", "settings/x.txt");
}

#[test]
fn a_file_that_a_rule_gives_to_a_group_reruns_the_groups_go_target() {
    owned(&go(&["settings/x.txt"], |_| {}));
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
    passes(sample, "code");
    for path in ["kit/near.txt", "far/deep.txt", "other/deep.txt"] {
        breaks(sample, "code", path);
    }
    // The second link leads elsewhere, to files of the same names and bytes.
    let dir = sample.dir.path();
    write(dir, "copy/deep.txt", "good\n");
    symlink("../other/deep.txt", dir.join("copy/file.txt")).unwrap();
    std::fs::remove_file(dir.join("kit/more")).unwrap();
    symlink("../copy", dir.join("kit/more")).unwrap();
    passes(sample, "code");
    breaks(sample, "code", "copy/deep.txt");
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
    passes(&sample, "code");
    breaks(&sample, "code", "free.txt");
}

#[test]
fn a_go_target_counts_what_a_chain_and_a_circle_of_links_leads_to() {
    followed(&go(&CHAIN, chain));
}
