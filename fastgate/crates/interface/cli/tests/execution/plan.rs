//! `fastgate plan` with explicit paths and with changes from a real Git repository.

use super::parts::roots::split;
use crate::common;
use crate::common::{Sample, code, git, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Two boundaries with a check each. Both use `lib`, which has none, and `api.unit` reads a file that
/// is ignored for everybody else.
const CONFIG: &[(&str, &str)] = &[
    ("fastgate.yaml", "id: fixture\n"),
    ("boundaries/lib.yaml", "paths: [lib/**]\n"),
    (
        "boundaries/api.yaml",
        "paths: [api/**]\nuses: [lib]\n\
         custom: { unit: { type: test, run: ['true'], reads: [docs/api.md] } }\n",
    ),
    ("boundaries/web.yaml", WEB),
    (".fastignore", "**/README.md\ndocs/**\n"),
];
const WEB: &str = "paths: [web/**]\nuses: [lib]\n\
                   custom: { unit: { type: test, run: ['true'], reads: [] } }\n";

fn write(dir: &Path, path: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().expect("a parent")).expect("folders");
    fs::write(file, path).expect("a file");
}

/// An explicit project ID lets the plan read timing history without consulting Git.
fn project_without_git() -> Sample {
    let sample = Sample::without_repo(&[]);
    sample.config(CONFIG);
    write_sources(sample.dir.path());
    sample
}

fn write_sources(dir: &Path) {
    for f in [
        "lib/a.rs",
        "api/b.py",
        "web/c.ts",
        "web/layout/d.ts",
        "README.md",
    ] {
        write(dir, f);
    }
}

/// The sample with this file's config and a few sources committed on `main`, HEAD on `work`.
fn project() -> Sample {
    let s = Sample::with_config(CONFIG);
    let dir = s.dir.path();
    write_sources(dir);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "project"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    s
}

fn names(doc: &Value, key: &str) -> Vec<String> {
    doc[key]
        .as_array()
        .expect("a list")
        .iter()
        .map(|t| t["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[test]
fn without_a_change_set_the_plan_is_every_default_target() {
    let s = project_without_git();
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "full-run");
    assert_eq!(names(&doc, "targets"), ["api.unit", "web.unit"]);
    assert_eq!(doc["targets"][0]["last_time"], Value::Null);
    assert_eq!(doc["skipped_untracked"], Value::Null);
    let text = stdout(&s.run(&["plan"]));
    assert!(text.contains("never run"), "{text}");
}

#[test]
fn a_plan_of_mixed_changes_gives_each_target_its_reasons_in_json_and_text() {
    let s = project();
    let dir = s.dir.path();
    fs::write(dir.join("lib/a.rs"), "changed").expect("an edit");
    fs::write(dir.join("web/layout/d.ts"), "changed").expect("an edit");
    // `.fastignore` has `docs/**`, but `api.unit` reads this file.
    write(dir, "docs/api.md");
    write(dir, "api/two words.py");
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["outcome"], "selected");
    assert!(doc["base"].as_str().is_some_and(|b| b.len() == 40));
    assert_eq!(doc["paths"].as_array().expect("paths").len(), 4, "{doc:#}");
    assert_eq!(names(&doc, "targets"), ["api.unit", "web.unit"]);
    let reasons = doc["targets"][0]["reasons"].as_array().expect("reasons");
    assert!(
        reasons
            .iter()
            .any(|r| r["kind"] == "reads" && r["path"] == "docs/api.md"),
        "a target reads an ignored path: {doc:#}"
    );
    let reason = &doc["targets"][1]["reasons"][0];
    let shown = ["path", "owner", "via"].map(|key| &reason[key]);
    assert_eq!(
        serde_json::json!([shown, reason["rule"]["glob"]]),
        serde_json::json!([["lib/a.rs", "lib", ["web", "web.unit"]], "lib/**"])
    );
    // The used boundary and the check's own both contribute reasons.
    assert_eq!(
        doc["targets"][1]["paths"],
        serde_json::json!(["lib/a.rs", "web/layout/d.ts"])
    );
    assert_eq!(
        doc["next"][0], "fastgate plan --explain 'api/two words.py'",
        "a path a shell would split is quoted"
    );
}

#[test]
fn an_unowned_path_reaches_no_target() {
    let s = project();
    write(s.dir.path(), "Makefile");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "all-ignored");
    assert!(names(&doc, "targets").is_empty());
    assert_eq!(doc["paths"][0]["fate"], "unowned");
}

#[test]
fn a_docs_only_change_and_no_change_say_what_a_run_would_exit() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "nothing-changed");
    assert_eq!(doc["run_exit"], 0);
    fs::write(s.dir.path().join("README.md"), "changed").expect("an edit");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "all-ignored");
    assert_eq!(doc["run_exit"], 0);
    assert!(stdout(&s.run(&["plan", "--changed", "main"])).contains("a run passes with exit 0"));
}

#[test]
fn explain_shows_each_boundary_of_the_path_and_the_targets() {
    let s = project_without_git();
    let layout = "paths: [web/layout/**]\n\
                  custom: { focus: { type: test, run: ['true'], reads: [] } }\n";
    s.write(".fastgate/boundaries/layout.yaml", layout);
    let (doc, out) = s.json(&["plan", "--explain", "web/layout/d.ts"]);
    assert_eq!(code(&out), 0);
    let path = &doc["paths"][0];
    assert_eq!(path["owner"], "layout");
    assert_eq!(path["also_owned"][0]["owner"], "web");
    assert_eq!(path["also_owned"][0]["rule"]["glob"], "web/**");
    assert_eq!(names(&doc, "targets"), ["layout.focus", "web.unit"]);
    common::conforms(&s, &["plan"], &doc);
    let text = stdout(&s.run(&["plan", "--explain", "./web/layout/d.ts"]));
    assert!(text.contains("layout") && text.contains("web"), "{text}");
}

#[test]
fn explaining_a_path_outside_the_project_reaches_no_target() {
    let s = project_without_git();
    let outside = s.dir.path().parent().expect("a parent").join("x.rs");
    for path in [outside.to_str().expect("UTF-8"), "../sibling/README.md"] {
        let (doc, out) = s.json(&["plan", "--explain", path]);
        assert_eq!(code(&out), 0, "{path}: {doc:#}");
        assert_eq!(doc["outcome"], "all-ignored", "{path}");
        assert_eq!(doc["paths"][0]["fate"], "outside-root", "{path}");
        assert!(names(&doc, "targets").is_empty(), "{path}");
    }
    let root = s.dir.path().canonicalize().expect("a root");
    let inside = root.join("web/layout/d.ts");
    let (doc, _) = s.json(&["plan", "--explain", inside.to_str().expect("UTF-8")]);
    assert_eq!(doc["paths"][0]["owner"], "web");
}

#[test]
fn a_bad_ref_exits_2() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "no-such-ref"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002");
}

#[test]
fn an_invalid_model_exits_2_before_any_selection() {
    let s = project_without_git();
    let bad = WEB.replace("[lib]", "[lib, ghost]");
    s.write(".fastgate/boundaries/web.yaml", &bad);
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG2047");
}

#[test]
fn a_git_dir_naming_another_checkout_stops_with_exit_3() {
    let s = project();
    let other = project();
    let theirs = other.dir.path().join(".git");
    let out = s.run_env(
        &["plan", "--changed", "main", "--json"],
        &[("GIT_DIR", theirs.to_str().expect("UTF-8"))],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(code(&out), 3, "{doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3006");
}

#[test]
fn the_follow_up_for_a_project_below_the_git_root_climbs_out_for_an_outside_path() {
    let s = project();
    let dir = s.dir.path();
    fs::create_dir_all(dir.join("sub")).expect("a folder");
    for part in [".fastgate", ".fastignore"] {
        fs::rename(dir.join(part), dir.join("sub").join(part)).expect("a move");
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "nest"]);
    git(dir, &["branch", "-f", "main"]);
    write(dir, "top.txt");
    let out = s.run_in(
        &dir.join("sub"),
        &["plan", "--changed", "main", "--json"],
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(doc["paths"][0]["fate"], "outside-root", "{doc:#}");
    let next = doc["next"][0].as_str().expect("a next step");
    assert_eq!(next, "fastgate plan --explain ../top.txt");
}

/// A run of several kinds goes on without a kind of check that the project does not have, and so
/// does the plan.
/// It says so each time, because an empty plan alone would read as a pass.
#[test]
fn a_kind_of_check_that_the_project_does_not_have_leaves_nothing_to_check() {
    let s = project();
    write(s.dir.path(), "lib/a.rs");
    for word in ["lint", "types", "checks"] {
        let of = format!("the project has no check of the kind {word}");
        let none = format!("nothing to check: {of} that a change can select");
        for more in [&[][..], &["--changed", "main"], &["--explain", "lib/a.rs"]] {
            let args = [&["plan", "--only", word], more].concat();
            let out = s.run(&args);
            assert_eq!(code(&out), 0, "{args:?}: {}", common::stderr(&out));
            let said = stdout(&out);
            assert!(said.lines().any(|line| line == none), "{args:?}: {said}");
            let (doc, _) = s.json(&args);
            common::conforms(&s, &["plan"], &doc);
            assert_eq!(doc["targets"], serde_json::json!([]), "{doc:#}");
            assert_eq!(doc["kinds"], serde_json::json!([word]), "{doc:#}");
        }
        let (doc, _) = s.json(&["plan", "--only", word]);
        assert_eq!(doc["run_exit"], 0, "{doc:#}");
    }
    let said = stdout(&s.run(&["plan", "--only", "tests"]));
    assert!(!said.contains("nothing to check"), "{said}");
}

/// A suite that runs only by name is named, so nobody takes the plan for all there is.
#[test]
fn a_plan_names_the_targets_that_run_only_by_name() {
    let suites: String = (0..10)
        .map(|n| {
            let suite = "type: test, run: ['true'], reads: [], when: asked";
            format!("  suite-{n}: {{ {suite}, description: Suite {n} }}\n")
        })
        .collect();
    let unit = "  unit: { type: test, run: ['true'], reads: [] }\n";
    let api = format!("paths: [api/**]\ncustom:\n{unit}{suites}");
    let parts = [("a", "true"), ("b", "true")];
    let sample = split(&parts, &[("boundaries/api.yaml", &api)]);
    let plan = |args: &[&str]| {
        let out = sample.kept_command().arg("plan").args(args).output();
        out.expect("the binary runs")
    };
    let (doc, exit) = common::document(&plan(&["--json"]));
    assert_eq!(exit, 0, "{doc:#}");
    common::conforms(&sample, &["plan"], &doc);
    let planned = doc["targets"].as_array().unwrap().iter();
    let planned: Vec<_> = planned
        .map(|target| target["name"].as_str().unwrap())
        .collect();
    assert_eq!(planned, ["api.unit", "split.mix"]);
    let left = doc["opt_in"].as_array().unwrap();
    assert_eq!(
        left.len(),
        10,
        "a part that its parent runs is not left out"
    );
    assert_eq!(left[0]["name"], "api.suite-0");
    assert_eq!(left[0]["description"], "Suite 0");
    let said = stdout(&plan(&[]));
    assert!(
        said.contains(
            "\n10 with `when: asked`, run only by name or with `fastgate run --all`:\n  api.suite-0 "
        ),
        "{said}"
    );
    assert!(
        said.contains(
            "Suite 7\n  and 2 more; `fastgate plan --json` lists every one under `opt_in`\n"
        ),
        "{said}"
    );

    let (doc, _) = common::document(&plan(&["--json", "--explain", "README.md"]));
    assert!(doc["opt_in"].is_null(), "{doc:#}");
}

/// The service `mail.server`, which `api.client` uses and `api.plain` does not.
fn with_service(service: &str) -> Sample {
    let sample = Sample::new();
    let one = |name: &str, more: &str| {
        format!("  {name}: {{ type: test, run: ['true'], reads: []{more} }}\n")
    };
    let api = format!(
        "paths: [app/**]\ncustom:\n{}{}",
        one("client", ", resources: [mail]"),
        one("plain", "")
    );
    sample.config(&[
        ("boundaries/api.yaml", &api),
        ("resources/mail.yaml", service),
    ]);
    sample.write("serve.sh", "sleep 600\n");
    sample
}

const MAIL: &str = "services:
  server:
    run: [sh, serve.sh]
    ready: ['true']
    cleanup: ['true']
    reads: ['seed/*.sql']
";

#[test]
fn a_changed_service_selects_only_the_checks_that_use_it() {
    let sample = with_service(MAIL);
    let root = sample.dir.path();
    let mail = ".fastgate/resources/mail.yaml";
    common::commit(root, "a service");
    // Every Git before 2.51 stops at this word, and an answer may not depend on Git's age.
    let tools = tempfile::tempdir().unwrap();
    let old = "case \"$*\" in *objectmode*) echo 'fatal: unknown format element: objectmode' >&2; exit 128;; esac";
    let path = common::fixture::shim(tools.path(), "git", old);
    let plan = |want: &[&str]| {
        let (doc, out) = sample.json_env(&["plan", "--changed", "HEAD"], &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(names(&doc, "targets"), want, "{doc}");
        doc
    };
    // No pass proves the service yet, so its check is due on a clean tree, and its neighbour is not.
    plan(&["api.client"]);
    sample.write(mail, &MAIL.replace("serve.sh]", "serve.sh, listen]"));
    let doc = plan(&["api.client"]);
    let reasons = doc["targets"][0]["reasons"].as_array().unwrap();
    assert!(reasons.iter().any(|reason| reason["path"] == mail), "{doc}");
}

/// With one thread, each target starts after the one before it proved its resource. All three still
/// belong to the run.
#[test]
fn a_run_keeps_its_targets_while_each_proves_its_resource() {
    let target = |name| {
        format!(
            "  {name}:\n    type: test\n    run: ['true']\n    reads: []\n    resources: [mail.main]\n"
        )
    };
    let targets = ["t", "u", "v"].map(target).concat();
    let boundary = format!("paths: ['app/**']\ncustom:\n{targets}");
    let mail = "services:\n  main:\n    reads: []\n    run: ['true']\n    cleanup: ['true']\n";
    let p = Sample::with_config(&[
        ("boundaries/fixture.yaml", &boundary),
        ("resources/mail.yaml", mail),
    ]);
    let root = p.dir.path();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "three targets and their resource"]);
    let run = || {
        let mut command = p.kept_command();
        let out = command
            .env(fastgate_queue::TEST_MACHINE_ENV, "cpu=1")
            .args(["run", "--only", "tests", "--json", "--changed", "HEAD"])
            .output();
        let out = out.expect("the binary runs");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
        (code(&out), doc)
    };
    let (exit, doc) = run();
    assert_eq!((exit, names(&doc, "targets").len()), (0, 3), "{doc}");
    let (exit, doc) = run();
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        doc["no_work"], "nothing_changed",
        "each resource is proven: {doc}"
    );
}

#[test]
fn resource_reasons_keep_deleted_inputs_and_names_from_shell_commands() {
    let service = MAIL.replace("[sh, serve.sh]", "[sh, -c, 'cat implicit.txt']");
    let sample = with_service(&service.replace("ready: ['true']", "ready: [touch, plan-invoked]"));
    let root = sample.dir.path();
    write(root, "seed/one.sql");
    write(root, "implicit.txt");
    common::commit(root, "fixtures");
    for path in ["seed/one.sql", "implicit.txt"] {
        fs::remove_file(root.join(path)).unwrap();
        let (doc, out) = sample.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(names(&doc, "targets"), ["api.client"], "{doc}");
        let reasons = doc["targets"][0]["reasons"].as_array().unwrap();
        assert!(reasons.iter().any(|r| r["path"] == path), "{doc}");
        assert!(!root.join("plan-invoked").exists());
        write(root, path);
    }
}

fn explain_fixture() -> Sample {
    let sample = with_service(MAIL);
    let root = sample.dir.path();
    fs::create_dir_all(root.join(".fastgate/scripts")).unwrap();
    fs::write(root.join(".fastgate/scripts/seed.sh"), "echo ok\n").unwrap();
    sample.write(".fastignore", ".fastgate/**\n");
    sample.write(
        ".fastgate/recipes/seed.yaml",
        "run: [sh, .fastgate/scripts/seed.sh]\nreads: []\nwrites: [seed.out]\n",
    );
    sample.write(
        ".fastgate/boundaries/api.yaml",
        "paths: ['**']\n\
         custom:\n  \
           client:\n    type: test\n    run: ['true']\n    reads: []\n    \
             resources: [mail.server]\n    recipes: [seed]\n  \
           other:\n    type: test\n    run: ['true']\n    reads: []\n",
    );
    sample.write(
        ".fastgate/boundaries/web.yaml",
        "paths: ['web/**']\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n",
    );
    write(root, "web/a.ts");
    common::commit(root, "multi and config explain");
    sample
}

#[test]
fn explain_takes_several_paths() {
    let sample = explain_fixture();
    let (doc, out) = sample.json(&[
        "plan",
        "--explain",
        "web/a.ts",
        ".fastgate/resources/mail.yaml",
    ]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["paths"].as_array().unwrap().len(), 2, "{doc:#}");
    assert_eq!(
        names(&doc, "targets"),
        ["api.client", "api.other", "web.unit"],
        "{doc:#}"
    );
    common::conforms(&sample, &["plan"], &doc);

    let (doc2, out2) = sample.json(&[
        "plan",
        "--explain",
        "web/a.ts",
        "--explain",
        ".fastgate/resources/mail.yaml",
    ]);
    assert_eq!(code(&out2), 0, "{doc2:#}");
    assert_eq!(names(&doc2, "targets"), names(&doc, "targets"), "{doc2:#}");
}

#[test]
fn explain_reports_fastgate_config_and_script_files() {
    let sample = explain_fixture();
    for (path, want_fate, want_targets) in [
        (
            ".fastgate/resources/mail.yaml",
            Some("config"),
            &["api.client"][..],
        ),
        (
            ".fastgate/fastgate.yaml",
            Some("config"),
            &["api.client", "api.other", "web.unit"][..],
        ),
        (
            ".fastgate/boundaries/web.yaml",
            Some("config"),
            &["web.unit"][..],
        ),
        (".fastgate/scripts/seed.sh", None, &["api.client"][..]),
    ] {
        let (doc, out) = sample.json(&["plan", "--explain", path]);
        assert_eq!(code(&out), 0, "{path}: {doc:#}");
        assert_eq!(doc["outcome"], "selected", "{path}: {doc:#}");
        if let Some(fate) = want_fate {
            assert_eq!(doc["paths"][0]["fate"], fate, "{path}: {doc:#}");
        }
        assert_eq!(names(&doc, "targets"), want_targets, "{path}: {doc:#}");
        common::conforms(&sample, &["plan"], &doc);
        let text = stdout(&sample.run(&["plan", "--explain", path]));
        assert!(!text.contains("ignored"), "{path}: {text}");
    }
}
