//! New-form regression tests for recipe prerequisites, Go replay, multi-root parts, and project
//! `reuse: false` on native checks.

use super::Project;
use crate::common::cargo::generate_lockfile;
use crate::common::target;
use crate::limits::RUN_MEMORY;

fn manifest(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
}

/// Row 1 (`RustGroup` `awaited` propagation): two recipe-free Rust checks share a Cargo build
/// group, and one of them reads a file written by a due recipe that a third check names. The
/// sibling must wait for the recipe too so it does not build early.
#[test]
fn a_rust_check_reading_a_recipes_output_holds_its_group_sibling() {
    let build_rs = r#"fn main() {
    let made = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../generated/data");
    println!("cargo::rerun-if-changed={}", made.display());
    if !made.exists() {
        std::fs::write(made.parent().unwrap().with_file_name("built-early"), "").unwrap();
    }
}
"#;
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, -c, 'sleep 0.5; mkdir -p generated && echo ok > generated/data']\n\
             reads: [spec]\nwrites: ['generated/**']\n",
        ),
        (
            ".fastgate/boundaries/a.yaml",
            "paths: ['a/**', 'generated/**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  unit: { packages: [a], programs: [lib] }\n",
        ),
        (
            ".fastgate/boundaries/b.yaml",
            "paths: ['b/**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  unit: { packages: [b], programs: [lib] }\n",
        ),
        (
            ".fastgate/boundaries/trig.yaml",
            "paths: ['spec']\ncustom:\n  \
             run: { type: test, run: [cat, generated/data], reads: [], recipes: [gen] }\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = ['a', 'b']\nresolver = '3'\n",
        ),
        ("a/Cargo.toml", &manifest("a")),
        ("a/build.rs", build_rs),
        ("a/src/lib.rs", "#[test] fn a() {}\n"),
        ("b/Cargo.toml", &manifest("b")),
        ("b/src/lib.rs", "#[test] fn b() {}\n"),
        ("spec", "1\n"),
        (".gitignore", "target\nbuilt-early\n"),
    ]);
    generate_lockfile(project.root());
    project.commit("lockfile");
    project.env.push(RUN_MEMORY);
    let (doc, exit) = project.ask(&["run", "a.unit", "b.unit", "trig.run"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        !project.root().join("built-early").exists(),
        "`b.unit` built `a` before `gen` finished: {doc}"
    );
}

/// Row 2: a Rust check that waits for a recipe must not narrow its packages to the edited crate,
/// because the recipe may turn that edit into inputs for another crate.
#[test]
fn a_rust_check_with_a_recipe_does_not_narrow_to_the_edited_crate() {
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, -c, 'cp b/src/lib.rs generated']\nreads: ['b/**']\nwrites: ['generated']\n",
        ),
        (
            ".fastgate/boundaries/rust.yaml",
            "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  all: { packages: [a, b], recipes: [gen] }\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = ['a', 'b']\nresolver = '3'\n",
        ),
        ("a/Cargo.toml", &manifest("a")),
        (
            "a/src/lib.rs",
            "#[test]\nfn reads_generated() {\n    let s = std::fs::read_to_string(\"../generated\").unwrap();\n    assert!(s.contains(\"good\"), \"{s}\");\n}\n",
        ),
        ("b/Cargo.toml", &manifest("b")),
        ("b/src/lib.rs", "// good\n#[test] fn b() {}\n"),
        (".gitignore", "target\ngenerated\n"),
    ]);
    generate_lockfile(project.root());
    project.commit("lockfile");
    project.env.push(RUN_MEMORY);
    // Run 1 populates `generated` with `// good` and proves the workspace passes.
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    // Edit only `b/src/lib.rs` (a `.rs` file); `a` does not depend on `b` in Cargo, so Cargo
    // narrowing would plan only `packages: ["b"]` and skip `a` (wrong green).
    project.write("b/src/lib.rs", "// bad\n#[test] fn b() {}\n");
    let (doc, exit) = project.ask(&["run", "--changed", "HEAD"]);
    assert_eq!(exit, 1, "must run `a` and fail, not narrow to `b`: {doc}");
}

/// Row 3: a Go check with a recipe does not trust `only_source` for wide packages (which call an
/// external helper built from `.go` source), while a sibling Go check without recipes keeps Go's
/// cache on a `.go`-only edit.
#[test]
fn a_go_check_with_a_recipe_does_not_reuse_wide_go_cache_while_plain_keeps_it() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/helper.yaml",
            "run: [sh, -c, 'go build -o stepped/helper_bin ./helper && echo ok > helper.stamp']\n\
             reads: ['helper/**']\nwrites: ['helper.stamp']\n",
        ),
        (
            ".fastgate/boundaries/stepped.yaml",
            "paths: ['stepped/**', 'helper/**']\nlanguage: go\n\
             lint: false\nformat: false\ntypecheck: false\n\
             test:\n  unit: { packages: ['./stepped'], recipes: [helper] }\n",
        ),
        (
            ".fastgate/boundaries/plain.yaml",
            "paths: ['plain/**', 'plain2/**']\nlanguage: go\n\
             lint: false\nformat: false\ntypecheck: false\n\
             test:\n  unit: { packages: ['./plain', './plain2'] }\n",
        ),
        ("go.mod", "module example.com/t\n\ngo 1.22\n"),
        (
            "helper/main.go",
            "package main\nimport \"fmt\"\nfunc main() { fmt.Print(\"good\") }\n",
        ),
        (
            "stepped/stepped_test.go",
            "package stepped\nimport (\"os/exec\"; \"testing\")\n\
             func TestHelper(t *testing.T) {\n  out, err := exec.Command(\"./helper_bin\").Output()\n  \
             if err != nil || string(out) != \"good\" { t.Fatalf(\"got %q %v\", out, err) }\n}\n",
        ),
        (
            "plain/plain_test.go",
            "package plain\nimport (\"os/exec\"; \"testing\")\n\
             func TestPlain(t *testing.T) { _, _ = exec.Command(\"true\").Output() }\n",
        ),
        (
            "plain2/plain2_test.go",
            "package plain2\nimport \"testing\"\nfunc TestPlain2(t *testing.T) {}\n",
        ),
        // Go makes `helper_bin-go-tmp-umask` for a moment beside the program. Listed by Git, it is a
        // file that changed while `plain` ran, and Go's saved results then count no more.
        (".gitignore", "helper.stamp\nstepped/helper_bin*\n"),
    ]);
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    // 1. Editing only a `.go` file in plain2 keeps Go's cache for unchanged wide pkg `plain`
    //    even though `stepped.unit` has a recipe in the same project.
    project.write(
        "plain2/plain2_test.go",
        "package plain2\nimport \"testing\"\nfunc TestPlain2(t *testing.T) { _ = 1 }\n",
    );
    let (doc, exit) = project.ask(&["run", "plain.unit", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{doc}");
    let why = target(&doc, "plain.unit")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(
        why.contains("1 of its packages that can start programs rested"),
        "recipe-free plain.unit should let unchanged wide pkg rest: {doc}"
    );
    project.commit("plain2 edit");
    // 2. Editing only helper/main.go (`.go` only!) must NOT let `stepped.unit` rest: it rebuilds
    //    `NOTES/helper` (outside fanotify) and fails on "bad" even though helper.stamp bytes did
    //    not change!
    project.write(
        "helper/main.go",
        "package main\nimport \"fmt\"\nfunc main() { fmt.Print(\"bad\") }\n",
    );
    let (doc, exit) = project.ask(&["run", "stepped.unit", "--changed", "HEAD"]);
    assert_eq!(exit, 1, "stepped.unit must fail on new helper: {doc}");
}

/// Row 5: when a recipe declares `writes: ['dist/**']` and a check's `reads` names only
/// `dist/a.txt`, the check's watch must still descend into `dist/sub/` and learn an ignored
/// `dist/sub/b.txt` that it opens, so an edit to `dist/sub/b.txt` invalidates the pass.
#[cfg(target_os = "linux")]
#[test]
fn a_check_that_reads_an_unnamed_file_under_its_recipes_writes_learns_it() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, -c, 'mkdir -p dist/sub && echo a > dist/a.txt && [ -e dist/sub/b.txt ] || echo ok > dist/sub/b.txt']\n\
             reads: [spec]\nwrites: ['dist/**']\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: ['api/**']\ncustom:\n  \
             t: { type: test, recipes: [gen], reads: ['dist/a.txt'], \
                  run: [sh, -c, 'cat dist/a.txt > /dev/null && test \"$(cat dist/sub/b.txt)\" = ok'] }\n",
        ),
        ("api/code", "1\n"),
        ("spec", "1\n"),
        (".gitignore", "dist\n"),
    ]);
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "api.t")["cache"]["state"], "reused", "{doc}");
    project.write("dist/sub/b.txt", "bad\n");
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(
        exit, 1,
        "editing dist/sub/b.txt must run api.t fresh and fail: {doc}"
    );
}

/// Row 6: a multi-root group (`RunKind::Parts`) whose recipe fails must exit 3 without running
/// any of its parts.
#[test]
fn a_multi_root_check_does_not_run_its_parts_when_its_recipe_fails() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/broken.yaml",
            "run: [sh, -c, 'exit 1']\nreuse: false\n",
        ),
        (
            ".fastgate/boundaries/go.yaml",
            "paths: ['**']\nlanguage: go\nroot: [r1, r2]\n\
             lint: false\nformat: false\ntypecheck: false\n\
             test:\n  unit: { recipes: [broken] }\n",
        ),
        ("r1/go.mod", "module example.com/r1\n\ngo 1.22\n"),
        (
            "r1/r1_test.go",
            "package r1\nimport (\"os\"; \"testing\")\n\
             func TestR1(t *testing.T) { _ = os.WriteFile(\"../part-ran\", []byte(\"1\"), 0600) }\n",
        ),
        ("r2/go.mod", "module example.com/r2\n\ngo 1.22\n"),
        (
            "r2/r2_test.go",
            "package r2\nimport (\"os\"; \"testing\")\n\
             func TestR2(t *testing.T) { _ = os.WriteFile(\"../part-ran\", []byte(\"2\"), 0600) }\n",
        ),
        (".gitignore", "part-ran\n"),
    ]);
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(
        exit, 3,
        "failed recipe on multi-root parts must exit 3: {doc}"
    );
    assert!(
        !project.root().join("part-ran").exists(),
        "no part may run when its recipe failed: {doc}"
    );
}

/// Row 9 (contract proof): project-level `checks.reuse: false` reaches native lint, format, and
/// typecheck so none of them reuses a cached pass.
#[test]
fn project_reuse_false_reaches_native_lint_format_and_typecheck() {
    let mut project = Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "checks: { fail-fast: false, reuse: false }\n",
        ),
        (
            ".fastgate/boundaries/rust.yaml",
            "paths: ['**']\nlanguage: rust\n",
        ),
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("src/lib.rs", "#[test]\nfn ok() {}\n"),
    ]);
    generate_lockfile(project.root());
    project.commit("lockfile");
    project.env.push(RUN_MEMORY);
    for round in [1, 2] {
        let (doc, exit) = project.ask(&["gate", "--all"]);
        assert_eq!(exit, 0, "round {round}: {doc}");
        let text = doc.to_string();
        assert!(
            !text.contains("\"reused\":{") && !text.contains("\"state\":\"reused\""),
            "round {round}: project reuse: false must prevent reuse on every rung: {doc}"
        );
    }
}
