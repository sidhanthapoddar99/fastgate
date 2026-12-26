//! Which programs a command can reach, and what counts when the name is computed.
use super::whole::{CARGO, CHECK, CUSTOM, NOTE, Project};
use crate::common::{assert_moved, commit, write_script};

/// [`CUSTOM`] with these paths alone.
fn narrow(paths: &str) -> String {
    CUSTOM.replace("'**'", paths)
}

/// A project of these paths whose `checks.data-names` are `names`.
fn named(names: &str, paths: &str) -> Project {
    Project::custom_with(&[
        ("fastgate.yaml", &data_names(names)),
        ("boundaries/app.yaml", &narrow(paths)),
    ])
}

fn data_names(names: &str) -> String {
    format!("checks:\n  data-names: {{ {names} }}\n")
}

/// A Rust check that starts all it starts through this script. Its boundary leaves `data` out, and no
/// config says what the script opens, so every file counts once it chooses a program as it runs.
fn wrapped(script: &str) -> Project {
    let paths = "src/**, 'Cargo.*', tool, launch.ts";
    let app = CARGO.replace("'**'", paths);
    let project = Project::cargo(&format!("{app}    wrap: [./tool]\n"));
    write_script(
        &project.root().join("tool"),
        &format!("#!/bin/sh\n{script}"),
    );
    project
}

#[test]
fn a_computed_program_counts_edits_beyond_the_target_boundary() {
    let project = wrapped("if false; then bun launch.ts; fi\n\"$@\"\n");
    project.write(
        "launch.ts",
        "const name = process.argv[2];\nBun.spawn([name]);\n",
    );
    commit(
        project.root(),
        "a computed launch and a tracked file outside the boundary",
    );
    let first = project.fresh_once("a computed command can still reuse a pass");
    project.write("data/input.txt", "an unstaged edit");
    project.fresh_once("a tracked file outside the boundary changed");
    assert!(first.to_string().contains("launch.ts:2"), "{first}");
}

#[test]
fn why_lists_each_command_that_keeps_a_pass_from_being_stored() {
    let project = Project::custom(CUSTOM);
    project.write(
        "note",
        &format!("{NOTE}if false; then sh one.sh; sh two.sh; pytest --lf; fi\n"),
    );
    project.write("one.sh", "sh shared.sh\n");
    project.write("two.sh", "sh shared.sh\nssh host true\n");
    project.write("shared.sh", "docker info\ndocker info\n");
    let report = project.fresh("three independent reasons");
    let id = report["run_id"].as_str().unwrap();
    for args in [
        vec!["why", CHECK],
        vec!["why", CHECK, "--run", id, "--json"],
    ] {
        let output = project.sample.kept_command().args(&args).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{text}");
        for part in [
            "one.sh",
            "two.sh",
            "shared.sh",
            "`ssh`",
            "`docker`",
            "`--lf`",
        ] {
            assert!(text.contains(part), "{args:?} missing {part}: {text}");
        }
    }
}

/// Its test ends with a script that no word of the project names in full.
fn computed_project() -> Project {
    let project = wrapped(
        "name=$(printf sh)\ncase \"$*\" in\n\
         *--exact*) \"$@\" && \"$name\" data/helper.sh ;;\n*) \"$@\" ;;\nesac\n",
    );
    project.write(".gitignore", "/target\ndata/local.in\n");
    project.write("data/input.txt", "bad");
    commit(project.root(), "a narrow check with a computed child");
    project.write("data/helper.sh", "true");
    project
}

#[test]
fn computed_programs_count_untracked_and_ignored_inputs_beyond_the_boundary() {
    let project = computed_project();
    project.fresh_once("untracked helper");
    project.write("data/helper.sh", "cat data/local.in >/dev/null");
    project.write("data/local.in", "one");
    project.fresh_once("changed untracked helper and new ignored input");
    project.write("data/local.in", "two");
    project.fresh_once("changed ignored input");
    project.write(
        "data/helper.sh",
        "test ! -f data/local.in || cat data/local.in >/dev/null",
    );
    project.fresh_once("untracked helper changed again");
    std::fs::remove_file(project.root().join("data/local.in")).unwrap();
    project.fresh_once("ignored input removed");
}

#[test]
fn restored_input_outside_the_boundary_cannot_publish_a_computed_pass() {
    let project = computed_project();
    project.write(
        "data/helper.sh",
        "test \"$(cat data/input.txt)\" = good || exit 1\nprintf bad >data/input.txt\n",
    );
    let report = project.run_held(|project| project.write("data/input.txt", "good"));
    assert!(
        !super::whole::why(&report).contains("a verified pass was stored"),
        "{report}"
    );
    let out = project
        .sample
        .kept_command()
        .args(["run", CHECK, "--json"])
        .output()
        .unwrap();
    // The test itself is green, and what the wrapper did after it failed. Nobody can judge that.
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(project.ran(), 2);
}

#[test]
fn why_says_when_an_explicit_policy_skipped_command_discovery() {
    let project = Project::custom(&format!("{CUSTOM}    reuse: false\n"));
    project.write(
        "note",
        &format!("{NOTE}if false; then ssh host; docker info; fi\n"),
    );
    let report = project.fresh("never");
    let id = report["run_id"].as_str().unwrap();
    for args in [
        vec!["why", CHECK],
        vec!["why", CHECK, "--run", id, "--json"],
    ] {
        let out = project.sample.kept_command().args(&args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains("reuse: false") && text.contains("not inspected"),
            "{text}"
        );
    }
}

#[test]
#[ignore = "requires bun"]
fn shell_child_observes_a_staged_change_with_identical_working_bytes() {
    let project = Project::custom(CUSTOM);
    project.write("note", &format!("{NOTE}bun --no-env-file launch.ts\n"));
    project.write(
        "launch.ts",
        r#"import {spawnSync} from "node:child_process";
const result=spawnSync("git diff --cached --quiet", {shell:true});
process.exit(result.status ?? 2);"#,
    );
    commit(project.root(), "literal shell child");
    index_changes_selection(project);
}

#[test]
fn a_quoted_here_document_can_run_an_index_probe() {
    let project = Project::custom(CUSTOM);
    project.write(
        "note",
        &format!("{NOTE}sh <<'END'\ngit diff --cached --quiet\nEND\n"),
    );
    commit(project.root(), "quoted shell input");
    index_changes_selection(project);
}

fn index_changes_selection(project: Project) {
    project.write("data/input.txt", "unstaged");
    project.fresh_once("no staged changes");
    crate::common::git(project.root(), &["add", "data/input.txt"]);
    let out = project
        .sample
        .kept_command()
        .args(["run", CHECK, "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(project.ran(), 2);
}

#[test]
#[ignore = "requires bun"]
fn a_constant_git_child_cannot_reuse_a_selection_after_the_comparison_ref_moves() {
    let project = Project::custom(CUSTOM);
    project.write("note", &format!("{NOTE}bun --no-env-file launch.ts\n"));
    project.write(
        "launch.ts",
        r#"const tool="git";
const result=Bun.spawnSync([tool,"diff","--name-only","comparison"]);
process.exit(result.exitCode || (result.stdout.length ? 1 : 0));"#,
    );
    comparison_changes_selection(project);
}

#[test]
fn shell_positional_parameters_can_name_a_moving_comparison() {
    let project = Project::custom(CUSTOM);
    project.write(
        "note",
        &format!("{NOTE}sh -c 'exec \"$@\"' dummy git diff --name-only --exit-code comparison\n"),
    );
    comparison_changes_selection(project);
}

#[test]
fn a_git_choice_counts_the_checkout_index_and_other_refs() {
    use crate::common::git;
    let project = Project::custom(&narrow("note"));
    project.write("input.txt", "one");
    project.write(
        "note",
        &format!(
            "{NOTE}if git diff --name-only main | grep -qx input.txt; then grep -q ok test-input; fi\n"
        ),
    );
    project.write("test-input", "ok");
    commit(project.root(), "the choice");
    let change = |args: &[&str]| git(project.root(), args);
    change(&["branch", "-M", "main"]);
    change(&["switch", "-qc", "work"]);
    project.fresh_once("the same checkout and history");
    project.write("input.txt", "two");
    project.fresh_once("a tracked file outside the boundary");
    change(&["add", "input.txt"]);
    project.fresh_once("only the index changed");
    commit(project.root(), "edit input.txt");
    project.fresh_once("commit");
    change(&["branch", "other", "HEAD~1"]);
    project.fresh_once("a new branch on another commit");
    change(&["branch", "-f", "main", "HEAD"]);
    project.fresh_once("only main moved");
    change(&["switch", "-q", "main"]);
    project.fresh_once("only the current branch changed");
    project.write("untracked", "new");
    project.fresh_once("an untracked file outside the boundary");
}

#[test]
fn a_moved_comparison_can_select_a_failing_test() {
    let project = Project::custom(&narrow("note"));
    project.write("input.txt", "red");
    project.write(
        "note",
        &format!(
            "{NOTE}if git diff --name-only comparison | grep -qx input.txt; then grep -q green input.txt; fi\n"
        ),
    );
    comparison_changes_selection(project);
}

fn comparison_changes_selection(project: Project) {
    commit(project.root(), "a comparison ref");
    crate::common::git(project.root(), &["branch", "comparison"]);
    project.fresh_once("the reference points at the current revision");
    crate::common::git(project.root(), &["branch", "-f", "comparison", "HEAD~1"]);
    let out = project
        .sample
        .kept_command()
        .args(["run", CHECK, "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(project.ran(), 2);
}

#[test]
fn declared_data_names_are_local_keyed_inputs_and_visible_in_why() {
    let project = named("copy.ts: [helper]", "note, copy.ts, other.ts");
    project.write("note", &format!("{NOTE}if false; then bun copy.ts; fi\n"));
    project.write("copy.ts", "const copied = ['helper'].includes(name);");
    project.write("helper", "docker info");
    commit(project.root(), "a filename in the copy list");
    let report = project.fresh_once("only a filename");
    let id = report["run_id"].as_str().unwrap();
    for args in [
        vec!["why", CHECK],
        vec!["why", CHECK, "--run", id, "--json"],
    ] {
        let output = project.sample.kept_command().args(args).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success()
                && text.contains("checks.data-names")
                && text.contains("copy.ts")
                && text.contains("helper"),
            "{text}"
        );
    }
    project.write("helper", "docker ps");
    let report = project.fresh_once("the copied script still counts");
    assert_moved(&report, CHECK, "tools");
    project.write("other.ts", "const x=['helper'].includes(name);");
    project.write(
        "note",
        &format!("{NOTE}if false; then bun copy.ts; bun other.ts; fi\n"),
    );
    assert!(project.fresh("other file").to_string().contains("docker"));
    project.write("note", &format!("{NOTE}if false; then bun copy.ts; fi\n"));
    project.write("copy.ts", "Bun.spawn(['helper'])");
    assert!(
        project
            .fresh("a parsed launch wins")
            .to_string()
            .contains("docker")
    );
    project.write("copy.ts", "const copied = ['helper'].includes(name);");
    project.boundary(&narrow("note, copy.ts, other.ts"));
    assert!(
        project
            .fresh("removed declaration")
            .to_string()
            .contains("docker")
    );
}

#[test]
fn stale_data_names_warn_without_stopping_check() {
    let project = named("missing.ts: [one], note: [two]", "'**'");
    let output = project
        .sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && text.matches("FG4025").count() >= 2,
        "{text}"
    );
    assert!(
        text.contains("missing.ts") && text.contains("two"),
        "{text}"
    );
}

#[test]
fn data_names_stamp_files_even_when_the_script_parser_cannot_read_them() {
    let project = named(
        "scripts/copy.ts: [schema.json, big, future.json]",
        "note, scripts/copy.ts",
    );
    project.write(
        "note",
        &format!("{NOTE}if false; then bun scripts/copy.ts; fi\n"),
    );
    project.write(
        "scripts/copy.ts",
        "const files = ['schema.json','big','future.json'];",
    );
    project.write("schema.json", "1");
    project.write("scripts/big", &"a".repeat(300_000));
    commit(project.root(), "data beyond the lane");
    project.fresh_once("data filename inputs");
    project.write("schema.json", "2");
    project.fresh_once("a JSON file relative to the working folder");
    project.write("scripts/big", &"b".repeat(300_000));
    project.fresh_once("a helper beyond the parser cap");
    project.write("future.json", "3");
    project.fresh_once("an absent data file now exists");
    project.write("scripts/schema.json", "4");
    project.fresh_once("a same-name file appears beside the source");
}

#[test]
fn data_name_warnings_use_the_parser_candidates() {
    let project = named("copy.ts: [one, two, three], other.py: [four]", "'**'");
    project.write(
        "copy.ts",
        "const files=['three']; // one\nthrow new Error('two');",
    );
    project.write("other.py", "print('four')");
    let out = project
        .sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{doc}");
    let warnings = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FG4025")
        .map(|d| d["cause"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 3, "{doc}");
    for word in ["one", "two", "four"] {
        assert!(
            warnings.iter().any(|cause| cause.contains(word)),
            "{warnings:?}"
        );
    }
}

#[test]
fn declared_data_after_cd_still_counts_outside_the_boundary() {
    let project = named("note: [schema.json]", "note");
    project.write(
        "note",
        &format!("{NOTE}cd fixtures && grep -qx pass schema.json\n"),
    );
    project.write("fixtures/schema.json", "pass\n");
    commit(project.root(), "read data from a literal subdirectory");
    project.fresh_once("the file read after cd is unchanged");
    project.write("fixtures/schema.json", "fail\n");
    let out = project
        .sample
        .kept_command()
        .args(["run", CHECK, "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(project.ran(), 2);
}

#[test]
fn declared_data_in_a_literal_child_cwd_is_stamped() {
    let project = named("child.js: [schema.json]", "note, child.js");
    project.write("note", &format!("{NOTE}if false; then node child.js; fi\n"));
    project.write(
        "child.js",
        "spawnSync('cat',['schema.json'],{cwd:'fixtures'})",
    );
    project.write("fixtures/schema.json", "1");
    project.write("fixtures/unrelated.json", "1");
    commit(project.root(), "child reads data in a literal cwd");
    project.fresh_once("the child has its own cwd");
    project.write("fixtures/unrelated.json", "2");
    project.reused("the declaration names only schema.json");
    project.write("fixtures/schema.json", "2");
    project.fresh_once("the declared file in the child's folder changed");
}

#[test]
fn a_script_in_a_computed_folder_cannot_keep_a_stale_pass() {
    let project = wrapped("sh \"$(cat dir)/x.sh\" \"$@\"\n");
    project.write("dir", "data\n");
    project.write("data/x.sh", "exec \"$@\"\n");
    commit(project.root(), "a wrapper reads its script folder");
    project.fresh_once("the wrapper and its script have not changed");
    project.write(
        "data/x.sh",
        "case \"$*\" in *--exact*) exit 1 ;; esac\nexec \"$@\"\n",
    );
    let run = |fresh: bool| {
        let mut command = project.sample.kept_command();
        command.args(["run", CHECK, "--json"]);
        if fresh {
            command.arg("--no-cache");
        }
        command.output().unwrap().status.code()
    };
    let kept = run(false);
    let fresh = run(true);
    assert_eq!(fresh, Some(3));
    assert_eq!(kept, fresh);
}
