//! End-to-end tests of recipe naming, unopened-change proof, candidate `reads:` lines,
//! up-to-date Rust `BuiltFrom` coverage, listed top folders, and added files.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, document, target};
use serde_json::Value;

const TWO_GROUPS: &str = "\
paths: [one.sh, two.sh]
custom:
  one: { type: test, run: [sh, one.sh], reads: [], recipes: [stage] }
  two: { type: test, run: [sh, two.sh], reads: [], recipes: [stage] }
";

const TOP_LISTER: &str = "\
paths: [list_top.sh]
custom:
  lists_top: { type: test, run: [sh, list_top.sh], reads: [], recipes: [stage] }
";

const STAGE: &str = "\
run:
  - [sh, stage.sh]
reads: ['src/**']
writes: ['copy/**']
";

const STAGE_SH: &str = "\
mkdir -p copy/a copy/b copy/other
for f in src/a/*; do cmp -s \"$f\" \"copy/a/$(basename \"$f\")\" || cp \"$f\" \"copy/a/$(basename \"$f\")\"; done
for f in src/b/*; do cmp -s \"$f\" \"copy/b/$(basename \"$f\")\" || cp \"$f\" \"copy/b/$(basename \"$f\")\"; done
for f in src/other/*; do cmp -s \"$f\" \"copy/other/$(basename \"$f\")\" || cp \"$f\" \"copy/other/$(basename \"$f\")\"; done
";

const PIN: &str = include_str!("../../../../../../../rust-toolchain.toml");

/// The enclosing run measures its temporary space by listing folders there.
/// A watch cannot tell those reads from a test listing a recipe output.
fn watched(config: &[(&str, &str)]) -> Sample {
    let sample = Sample::on_disk();
    sample.config(config);
    sample
}

fn run_json(sample: &Sample, args: &[&str]) -> Value {
    let mut cmd = sample.kept_command();
    let out = cmd.args(args).arg("--json").output().expect("run fastgate");
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "args={args:?}: {doc:#}");
    doc
}

fn assert_finding_and_improve(project: &Sample) {
    let why_out = project
        .kept_command()
        .args(["why", "app.one"])
        .output()
        .expect("why");
    let why_text = String::from_utf8_lossy(&why_out.stdout);
    assert!(why_text.contains("recipe stage"), "{why_text}");
    assert!(why_text.contains("copy/other/note.txt"), "{why_text}");
    assert!(!why_text.contains("toolchain"), "{why_text}");

    let reuse = run_json(project, &["analyze", "reuse"]);
    let unopened = reuse["reuse"]["unopened_recipes"]
        .as_array()
        .expect("unopened_recipes");
    assert_eq!(unopened.len(), 1, "{reuse:#}");
    assert_eq!(unopened[0]["recipe"], "stage");
    let rec = unopened[0]["recommendation"].as_str().unwrap_or("");
    for needle in [
        "reads: ['copy/a/**']",
        "reads: ['copy/b/**']",
        "would have saved",
        "Change a file that the tests need and see them run.",
    ] {
        assert!(rec.contains(needle), "{rec}");
    }
    assert!(!rec.to_lowercase().contains("safe"), "{rec}");

    let improve = run_json(project, &["improve"]);
    let changes = improve["changes"].as_array().expect("changes");
    assert!(
        changes
            .iter()
            .any(|c| c["cause"] == "unopened_recipe" && c["code"] == "FG6926"),
        "expected unopened_recipe in improve: {improve:#}"
    );
}

fn assert_pasted_reads_behavior(project: &Sample) {
    let narrowed = "\
paths: [one.sh, two.sh]
custom:
  one: { type: test, run: [sh, one.sh], reads: ['copy/a/**'], recipes: [stage] }
  two: { type: test, run: [sh, two.sh], reads: ['copy/b/**'], recipes: [stage] }
";
    project.write(".fastgate/boundaries/app.yaml", narrowed);
    commit(project.dir.path(), "paste suggested reads lines");
    // Warm each pass in turn so sibling inotify watches do not record each other's opens.
    run_json(project, &["run", "app.one"]);
    run_json(project, &["run", "app.two"]);

    project.write("src/other/note.txt", "v3\n");
    let reused = run_json(project, &["run", "--no-fail-fast", "app.one", "app.two"]);
    assert!(
        !target(&reused, "app.one")["reused"].is_null(),
        "app.one must reuse: {reused:#}"
    );
    assert!(
        !target(&reused, "app.two")["reused"].is_null(),
        "app.two must reuse: {reused:#}"
    );

    project.write("src/a/keep.txt", "keep-a-v2\n");
    let ran_needed = run_json(project, &["run", "--no-fail-fast", "app.one", "app.two"]);
    assert!(
        target(&ran_needed, "app.one")["reused"].is_null(),
        "app.one must run on needed edit"
    );
    assert!(
        !target(&ran_needed, "app.two")["reused"].is_null(),
        "app.two must still reuse"
    );
}

#[test]
fn end_to_end_two_groups_finding_and_pasted_reads_line() {
    let project = watched(&[
        ("boundaries/app.yaml", TWO_GROUPS),
        ("recipes/stage.yaml", STAGE),
    ]);
    project.write(".gitignore", "/target\n/copy\n");
    project.write("src/a/keep.txt", "keep-a\n");
    project.write("src/b/keep.txt", "keep-b\n");
    project.write("src/other/note.txt", "v1\n");
    project.write("stage.sh", STAGE_SH);
    project.write("one.sh", "grep -q keep-a copy/a/keep.txt\n");
    project.write("two.sh", "grep -q keep-b copy/b/keep.txt\n");
    commit(project.dir.path(), "two groups with stage recipe");

    // 1. Cold run stores passes.
    let first = run_json(&project, &["run", "--no-fail-fast", "app.one", "app.two"]);
    assert!(target(&first, "app.one")["cache"]["rerun_cause"].is_null());

    // 2. Edit an unrelated file: both rerun naming `recipe stage` (never `toolchain`).
    project.write("src/other/note.txt", "v2\n");
    let r_one = run_json(&project, &["run", "app.one"]);
    let r_two = run_json(&project, &["run", "app.two"]);
    for (doc, name) in [(&r_one, "app.one"), (&r_two, "app.two")] {
        assert_eq!(
            target(doc, name)["cache"]["changed"],
            serde_json::json!(["recipe stage"])
        );
        assert_eq!(
            target(doc, name)["cache"]["rerun_cause"]["recipes"][0]["unopened_proven"],
            true
        );
    }

    // 3. `why`, `analyze reuse`, and `improve` emit one finding for `stage` with candidate lines.
    assert_finding_and_improve(&project);

    // 4. Pasting the suggested `reads:` lines makes the unrelated edit reuse and needed edit run.
    assert_pasted_reads_behavior(&project);
}

#[test]
fn listed_top_folder_advises_trimming_and_added_file_gives_no_finding() {
    let project = watched(&[
        ("boundaries/app.yaml", TOP_LISTER),
        ("recipes/stage.yaml", STAGE),
    ]);
    project.write(".gitignore", "/target\n/copy\n");
    project.write("src/a/keep.txt", "keep\n");
    project.write("src/b/keep.txt", "keep\n");
    project.write("src/other/note.txt", "v1\n");
    project.write("stage.sh", STAGE_SH);
    project.write(
        "list_top.sh",
        "ls copy >/dev/null\ngrep -q keep copy/a/keep.txt\n",
    );
    commit(project.dir.path(), "top lister");

    // 1. Cold run, then add a brand-new file -> must produce NO finding!
    run_json(&project, &["run", "app.lists_top"]);
    project.write("src/other/brand_new.txt", "added\n");
    let added = run_json(&project, &["run", "app.lists_top"]);
    assert_eq!(
        target(&added, "app.lists_top")["cache"]["rerun_cause"]["recipes"][0]["added_or_removed"],
        1
    );
    let reuse_added = run_json(&project, &["analyze", "reuse"]);
    assert!(
        reuse_added["reuse"].get("unopened_recipes").is_none(),
        "added file must yield no finding: {reuse_added:#}"
    );

    // 2. Edit an existing file in place while listing `copy` top folder -> finding kept,
    //    NO `reads:` line, advises having the recipe copy less.
    project.write("src/other/note.txt", "v2\n");
    let edited = run_json(&project, &["run", "app.lists_top"]);
    let rc = &target(&edited, "app.lists_top")["cache"]["rerun_cause"]["recipes"][0];
    assert_eq!(rc["unopened_proven"], true, "{rc:#}");
    assert_eq!(rc["top_folder_listed"], true, "{rc:#}");

    let reuse = run_json(&project, &["analyze", "reuse"]);
    let unopened = reuse["reuse"]["unopened_recipes"]
        .as_array()
        .expect("finding");
    assert_eq!(unopened.len(), 1);
    assert_eq!(unopened[0]["targets"][0]["advice"]["kind"], "trim_recipe");
    let rec = unopened[0]["recommendation"].as_str().unwrap_or("");
    assert!(rec.contains("copy less"), "{rec}");
    assert!(!rec.contains("reads: ["), "{rec}");
}

#[test]
fn up_to_date_rust_build_covers_built_from_sources_in_reads_line() {
    let boundary = "\
language: rust
paths: [app/**]
recipes: [stage]
lint: false
format: false
typecheck: false
";
    let rust_stage = "\
run:
  - [sh, stage.sh]
reads: ['src/**']
writes: ['copy/**']
";
    let rust_stage_sh = "\
mkdir -p copy/used copy/other
cmp -s src/used/data.txt copy/used/data.txt || cp src/used/data.txt copy/used/data.txt
cmp -s src/other/note.txt copy/other/note.txt || cp src/other/note.txt copy/other/note.txt
";
    let app_lib = "\
const DATA: &str = include_str!(\"../../copy/used/data.txt\");
#[test]
fn uses_embedded_recipe_file() {
    assert!(DATA.contains(\"ok\"));
}
";
    let sample = watched(&[
        ("recipes/stage.yaml", rust_stage),
        ("boundaries/app.yaml", boundary),
    ]);
    let dir = sample.dir.path();
    write_workspace(dir, &[("app", "", app_lib)]);
    for (path, text) in [
        ("src/used/data.txt", "ok-v1\n"),
        ("src/other/note.txt", "v1\n"),
        ("stage.sh", rust_stage_sh),
        ("rust-toolchain.toml", PIN),
        (".gitignore", "/target\n/copy\n"),
    ] {
        sample.write(path, text);
    }
    generate_lockfile(dir);
    commit(dir, "rust workspace with recipe include_str");

    // 1. Cold build compiles `app` (recording `copy/used/data.txt` via dep-info).
    run_json(&sample, &["run", "app.unit"]);

    // 2. Edit `src/other/note.txt`: Cargo sees `app` is UP TO DATE (opens zero source files!),
    //    yet `BuiltFrom` (`compiled_inputs`) must still put `copy/used` into `built_dirs` and
    //    into the suggested `reads:` line!
    sample.write("src/other/note.txt", "v2\n");
    let second = run_json(&sample, &["run", "app.unit"]);
    let rc = &target(&second, "app.unit")["cache"]["rerun_cause"]["recipes"][0];
    assert_eq!(rc["unopened_proven"], true, "{rc:#}");
    assert_eq!(rc["built_dirs"], serde_json::json!(["copy/used"]), "{rc:#}");

    let reuse = run_json(&sample, &["analyze", "reuse"]);
    let unopened = reuse["reuse"]["unopened_recipes"]
        .as_array()
        .expect("finding");
    assert_eq!(unopened.len(), 1, "{reuse:#}");
    assert_eq!(
        unopened[0]["targets"][0]["advice"]["line"], "reads: ['copy/used/**']",
        "{unopened:#?}"
    );
}
