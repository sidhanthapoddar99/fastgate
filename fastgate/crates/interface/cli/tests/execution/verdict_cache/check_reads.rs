//! `fastgate check --reads <check>`: one fresh run under a watch of the whole checkout, which
//! names each file the check opened that its pass does not count, and changes no pass.

use crate::common::{Sample, commit, conforms, document};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

mod budget;
mod interrupted;
mod parts;
mod programs;

const FRONT: &str = ".fastgate/boundaries/front.yaml";

/// `ui` in `front`, which uses `shared`, reads with `cat` the files `reads` names. `back` is another
/// lane. Git ignores `web/dist/` and `web/.cache/`, a cache by its name, and tracks `web/vendor/a.js`
/// under a name the built-in list skips for an untracked file.
fn project(reads: &str) -> Sample {
    project_running(&format!("cat {reads} > /dev/null"))
}

/// [`project`] whose `ui` runs the shell's `script`.
fn project_running(script: &str) -> Sample {
    let front = format!(
        "paths: ['web/**']\nuses: [shared]\ncustom:\n  \
         ui: {{ type: test, run: [sh, -c, '{script}'], reads: [] }}\n"
    );
    let sample = Sample::with_config(&[
        ("boundaries/front.yaml", &front),
        (
            "boundaries/back.yaml",
            "paths: ['api/**']\ncustom:\n  \
             server: { type: test, run: [cat, api/input.txt], reads: [] }\n",
        ),
        ("boundaries/shared.yaml", "paths: ['lib/**']\n"),
    ]);
    sample.write(".gitignore", "/web/dist/\n/web/.cache/\n");
    for path in [
        "web/input",
        "web/README.md",
        "web/vendor/a.js",
        "api/input.txt",
        "lib/input",
        "web/dist/out",
        "web/.cache/entry",
    ] {
        sample.write(path, "first");
    }
    commit(sample.dir.path(), "project");
    sample
}

/// `fastgate check --reads <check> --json`, its document and its exit.
fn audit(sample: &Sample, target: &str) -> (Value, i32) {
    let out = sample
        .kept_command()
        .args(["check", "--json", "--reads", target])
        .output()
        .unwrap();
    document(&out)
}

fn deep_tree(command: &str) -> Sample {
    let deep = format!(
        "paths: ['src/**']\ncustom:\n  \
         t: {{ type: test, run: [sh, -c, '{command}'], reads: [] }}\n"
    );
    let sample = Sample::with_config(&[("boundaries/b.yaml", &deep)]);
    sample.write("src/input", "declared");
    sample.write(".gitignore", "/deep/\n");
    commit(sample.dir.path(), "a check above an ignored tree");
    std::fs::create_dir_all(sample.dir.path().join("deep").join("d/".repeat(96))).unwrap();
    sample
}

#[test]
fn a_no_op_under_deep_empty_parents_needs_few_watches() {
    let sample = deep_tree("true");
    let (doc, exit) = audit(&sample, "b.t");
    let reads = &doc["reads"];
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert_eq!(reads["complete"], true, "{doc}");
    assert_eq!(
        reads["roots"]["deep"],
        serde_json::json!({
            "listed": 97, "eligible": 0, "watched": 0
        }),
        "{doc}"
    );
    assert!(reads["folders"]["watched"].as_u64().unwrap() < 10, "{doc}");
    assert_eq!(reads["lost_events"], false, "{doc}");
    assert!(named(&doc).is_empty(), "{doc}");
}

#[test]
fn an_undeclared_read_under_deep_empty_parents_is_seen() {
    let parent = format!("deep/{}", "d/".repeat(96));
    let sample = deep_tree(&format!("cat {parent}* > /dev/null"));
    let leaf = format!("{parent}input");
    sample.write(&leaf, "data");
    let (doc, exit) = audit(&sample, "b.t");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["reads"]["run"]["status"], "passed", "{doc}");
    assert_eq!(doc["reads"]["complete"], true, "{doc}");
    assert!(named(&doc).contains_key(&leaf), "{doc}");
    assert_eq!(
        doc["reads"]["roots"]["deep"],
        serde_json::json!({
            "listed": 97, "eligible": 1, "watched": 1
        }),
        "{doc}"
    );
}

fn run(sample: &Sample, expected: &str) -> Value {
    run_target(sample, "front.ui", expected)
}

fn run_target(sample: &Sample, target: &str, expected: &str) -> Value {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", target])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cache"]["state"], expected, "{doc}");
    doc
}

/// Each path the report names, with its place: `table key`, or `-` for none.
fn named(doc: &Value) -> BTreeMap<String, String> {
    let files = doc["reads"]["files"].as_array().unwrap();
    let place = |file: &Value| match &file["place"] {
        Value::Null => "-".to_owned(),
        place => format!(
            "{} {}",
            place["table"].as_str().unwrap(),
            place["key"].as_str().unwrap()
        ),
    };
    let named = files
        .iter()
        .map(|f| (f["path"].as_str().unwrap().to_owned(), place(f)));
    named.collect()
}

/// Widening the inventory to inspect one possible script does not make
/// the file a computed command. Its bytes still count.
#[test]
fn a_resolved_extensionless_operand_keeps_the_other_lane_out_of_the_key() {
    let sample = project("api/input");
    sample.write("api/input", "first");
    commit(sample.dir.path(), "plain operand outside the lane");
    resolved(&sample);
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["reads"]["complete"], true, "{doc}");
    assert!(named(&doc).is_empty(), "{doc}");
    sample.write("api/input", "changed");
    run(&sample, "fresh");
}

fn resolved(sample: &Sample) {
    let first = run(sample, "fresh");
    assert!(
        !first["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG4024"),
        "{first}"
    );
    run(sample, "reused");
    sample.write("api/input.txt", "unrelated edit");
    run(sample, "reused");
}

#[test]
fn a_script_in_the_other_lane_still_keys_its_bytes_and_nested_launches() {
    let sample = project_running("sh web/input");
    sample.write("web/input", "sh api/input");
    sample.write("api/input", "exit 0");
    commit(sample.dir.path(), "literal shell outside the lane");
    resolved(&sample);
    sample.write("api/input", "exit 1");
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "front.ui"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    sample.write("api/input", "name=true; \"$name\"");
    run(&sample, "fresh");
    // `reads` says what counts beside the scripts, so nothing more does. Only `check` tells that
    // nobody can follow the name.
    sample.write("api/input.txt", "a change under a computed program");
    run(&sample, "reused");
    let (checked, _) = sample.json(&["check"]);
    let note = "starts a program by a name made while it runs";
    assert!(checked.to_string().contains(note), "{checked}");
    sample.write("api/input", "if false; then docker info; fi");
    assert!(run(&sample, "fresh").to_string().contains("docker"));
}

/// A tracked doc in the lane, a tracked file in another lane and an ignored file in the lane are
/// each named with the line that counts them; a file the key counts, a tracked file under a
/// built-in name such as `vendor`, and a cache's file are not.
#[test]
fn the_report_names_each_file_the_pass_leaves_out_with_its_line() {
    // A name in full would count by itself.
    let reads = "web/input web/README.m? web/vendor/a.js api/input.tx? lib/input web/dist/out \
                 web/.cache/entry";
    let sample = project(reads);
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    let expected: BTreeMap<String, String> = [
        ("api/input.txt", "custom.ui reads"),
        ("web/README.md", "custom.ui reads"),
        ("web/dist/out", "custom.ui reads"),
    ]
    .into_iter()
    .map(|(path, place)| (path.to_owned(), place.to_owned()))
    .collect();
    assert_eq!(named(&doc), expected, "{doc}");
    let reads = &doc["reads"];
    assert_eq!(reads["complete"], true, "{doc}");
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    let kinds: Vec<(&str, &str, bool)> = reads["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let path = f["path"].as_str().unwrap();
            (
                path,
                f["git"].as_str().unwrap(),
                f["counted_on_linux"] == true,
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("api/input.txt", "listed", false),
            ("web/README.md", "listed", false),
            ("web/dist/out", "ignored", true),
        ]
    );
    let lines: Vec<&str> = reads["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["line"].as_str().unwrap())
        .collect();
    let line = r#"reads: ["api/input.txt", "web/README.md", "web/dist/out"]"#;
    assert_eq!(lines, [line]);
    let out = sample
        .kept_command()
        .args(["check", "--reads", "front.ui"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let wanted = format!("commit these lines in {FRONT}:\n\ncustom:\n  ui:\n    {line}\n");
    assert!(text.contains(&wanted), "{text}");
    assert!(
        text.contains("web/dist/out  ignored by Git, eligible for automatic tracking on Linux"),
        "{text}"
    );
    assert!(
        text.contains("4,096 folders") && text.contains("65,536 folders"),
        "{text}"
    );
    assert!(text.contains("another program"), "{text}");
}

/// The watch begins before the recipes, so what only a recipe reads is named too. What it made and
/// the check reads is in its `writes`, which count already.
#[test]
fn a_file_that_only_a_recipe_reads_is_named() {
    let sample = Sample::with_config(&[
        (
            "boundaries/front.yaml",
            "paths: ['web/**']\ncustom:\n  ui:\n    type: test\n    recipes: [schema]\n    \
             run: [sh, -c, 'cat web/dist/out > /dev/null']\n    reads: []\n",
        ),
        (
            "recipes/schema.yaml",
            "run: [sh, -c, 'mkdir -p web/dist && cat web/input api/schema.sq? > web/dist/out']\n\
             reads: [web/input]\nwrites: ['web/dist/**']\n",
        ),
    ]);
    sample.write(".gitignore", "/web/dist/\n");
    sample.write("web/input", "own");
    sample.write("api/schema.sql", "the other lane's");
    commit(sample.dir.path(), "a recipe before the check");
    let expected: BTreeMap<String, String> =
        [("api/schema.sql".to_owned(), "custom.ui reads".to_owned())].into();
    for made in ["for the first time", "again"] {
        let (doc, exit) = audit(&sample, "front.ui");
        assert_eq!(exit, 0, "{made}: {doc}");
        assert_eq!(doc["reads"]["complete"], true, "{made}: {doc}");
        assert_eq!(doc["reads"]["run"]["status"], "passed", "{made}: {doc}");
        assert_eq!(named(&doc), expected, "{made}: {doc}");
    }
}

/// Where `.fastignore` takes the docs in, every tracked doc counts like any other file, so a read of
/// one is not reported; the files the key still leaves out are.
#[test]
fn with_docs_included_a_tracked_doc_is_counted_and_not_reported() {
    let sample = project("web/README.m? api/input.tx?");
    sample.write(".fastignore", "!*.md\n");
    commit(sample.dir.path(), "the docs count");
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    let expected: BTreeMap<String, String> =
        [("api/input.txt".to_owned(), "custom.ui reads".to_owned())].into();
    assert_eq!(named(&doc), expected, "{doc}");
}

/// A tracked doc that a test reads and the config does not name is not counted. The printed line goes
/// below the check in the file of its boundary. Committed, it counts the doc.
#[test]
fn a_printed_line_counts_a_doc_once_it_is_committed() {
    let sample = project("web/README.m?");
    run(&sample, "fresh");
    sample.write("web/README.md", "not counted yet");
    run(&sample, "reused");
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    let lines = doc["reads"]["lines"].as_array().unwrap();
    let [line] = lines.as_slice() else {
        panic!("one line: {doc}");
    };
    let reads = "reads: [\"web/README.md\"]";
    let places = ["file", "section", "table", "line"].map(|key| line[key].as_str());
    let wanted = [FRONT, "custom.ui", "custom.ui", reads].map(Some);
    assert_eq!(places, wanted, "{doc}");
    let out = sample
        .kept_command()
        .args(["check", "--reads", "front.ui"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let wanted = format!("commit these lines in {FRONT}:\n\ncustom:\n  ui:\n    {reads}\n");
    assert!(text.contains(&wanted), "{text}");
    let held = std::fs::read_to_string(sample.dir.path().join(FRONT)).unwrap();
    assert!(held.contains("reads: []"), "{held}");
    sample.write(FRONT, &held.replace("reads: []", reads));
    commit(sample.dir.path(), "the printed line");
    run(&sample, "fresh");
    run(&sample, "reused");
    sample.write("web/README.md", "edited");
    run(&sample, "fresh");
}

/// Every file of `folder`, by its path below it, with its bytes.
pub(super) fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap().display().to_string();
                found.insert(name, std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    found
}

/// The audit answers from no pass, stores none and keeps nothing a later run reads: every file of
/// the store is the same after it, the record of the ignored files a pass learned included, which
/// it neither reads nor writes; and the pass stored before is still reused.
#[test]
fn the_report_changes_no_pass() {
    let sample = project("web/input web/README.md web/dist/out");
    run(&sample, "fresh");
    let cache = sample.home.path().join("fastgate/cache");
    let before = files(&cache);
    let names: Vec<&String> = before.keys().collect();
    assert!(names.iter().any(|name| name.contains("pass-")), "{names:?}");
    let records = |files: &BTreeMap<String, Vec<u8>>| {
        let counted = files.iter().filter(|(name, _)| name.contains("counted-"));
        counted
            .filter(|(_, bytes)| String::from_utf8_lossy(bytes).contains("web/dist/out"))
            .count()
    };
    assert!(
        records(&before) > 0,
        "the pass learned the ignored file: {names:?}"
    );
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["reads"]["run"]["status"], "passed", "{doc}");
    // The learned record claims no file: the audit reports what a pass counts with no record.
    let reported = doc["reads"]["files"].as_array().unwrap().iter();
    let reported: Vec<&str> = reported.filter_map(|f| f["path"].as_str()).collect();
    assert!(reported.contains(&"web/dist/out"), "{doc}");
    let after = files(&cache);
    assert_eq!(names, after.keys().collect::<Vec<_>>());
    let changed: Vec<&String> = before
        .keys()
        .filter(|name| before.get(*name) != after.get(*name))
        .collect();
    for name in &changed {
        eprintln!(
            "{name}\n  before {}\n  after  {}",
            String::from_utf8_lossy(&before[*name]),
            String::from_utf8_lossy(&after[*name])
        );
    }
    assert!(changed.is_empty(), "a stored file changed: {changed:?}");
    run(&sample, "reused");
}

/// A check that does not exist, or no name, is a usage error.
#[test]
fn an_unknown_or_missing_target_is_exit_2() {
    let sample = project("web/input");
    let (doc, exit) = audit(&sample, "no-such-target");
    assert_eq!(exit, 2, "{doc}");
    let out = sample
        .kept_command()
        .args(["check", "--reads"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn an_audit_counts_protected_ignored_reads_without_naming_them_in_config_lines() {
    let sample = project("web/dist/*.bin");
    let token = "private-audit-7156";
    sample.write(&format!("web/dist/{token}.bin"), "ordinary bytes");
    for json in [true, false] {
        let mut command = sample.kept_command();
        command
            .args(["check", "--reads", "front.ui"])
            .env("GITHUB_TOKEN", token);
        if json {
            command.arg("--json");
        }
        let out = command.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success());
        assert!(!text.contains(token));
        assert!(text.contains("protected"), "{text}");
        if json {
            let (report, _) = document(&out);
            assert_eq!(report["reads"]["protected"], 1);
            assert_eq!(report["reads"]["lines"], serde_json::json!([]));
        }
    }
}
