//! `fastgate check --reads <target>`: one fresh run under a watch of the whole checkout, which
//! names each file the target opened that its pass does not count, and changes no pass.

use crate::common::{Sample, commit, conforms, document};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

mod budget;
mod interrupted;
mod parts;
mod programs;

/// `ui` in `front`, which uses `shared`, reads with `cat` the files `reads` names. `back` is another
/// lane. Git ignores `web/dist/` and `web/.cache/`, a cache by its name, and tracks `web/vendor/a.js`
/// under a name the built-in list skips for an untracked file.
fn project(reads: &str) -> Sample {
    project_with(reads, "")
}

/// [`project`] with `head` written at the top of its config.
fn project_with(reads: &str, head: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!(
            r#"{head}
[boundary.front]
paths = ["web/**"]
uses = ["shared"]
[boundary.back]
paths = ["api/**"]
[boundary.shared]
paths = ["lib/**"]
[target.ui]
boundary = "front"
runner = "command"
command = ["sh", "-c", "cat {reads} > /dev/null"]
[target.server]
boundary = "back"
runner = "command"
command = ["cat", "api/input.txt"]
"#
        ),
    );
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

/// `fastgate check --reads <target> --json`, its document and its exit.
fn audit(sample: &Sample, target: &str) -> (Value, i32) {
    let out = sample
        .kept_command()
        .args(["check", "--json", "--reads", target])
        .output()
        .unwrap();
    document(&out)
}

fn deep_tree(command: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!(
            "[boundary.b]\npaths = ['src/**']\n[target.t]\nboundary = 'b'\nrunner = 'command'\ncommand = ['sh', '-c', '{command}']\n"
        ),
    );
    sample.write("src/input", "declared");
    sample.write(".gitignore", "/deep/\n");
    commit(sample.dir.path(), "target above an ignored tree");
    std::fs::create_dir_all(sample.dir.path().join("deep").join("d/".repeat(96))).unwrap();
    sample
}

#[test]
fn a_no_op_under_deep_empty_parents_needs_few_watches() {
    let sample = deep_tree("true");
    let (doc, exit) = audit(&sample, "t");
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
    let (doc, exit) = audit(&sample, "t");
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
    run_target(sample, "ui", expected)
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
    let (doc, exit) = audit(&sample, "ui");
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
    let sample = project("web/input");
    sample.write("web/input", "sh api/input");
    sample.write("api/input", "exit 0");
    let config = crate::common::project_text(sample.dir.path().join("fastgate.toml"))
        .unwrap()
        .replace("cat web/input > /dev/null", "sh web/input");
    sample.write("fastgate.toml", &config);
    commit(sample.dir.path(), "literal shell outside the lane");
    resolved(&sample);
    sample.write("api/input", "exit 1");
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    sample.write("api/input", "name=true; \"$name\"");
    let computed = run(&sample, "fresh");
    assert!(
        computed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG4024"),
        "{computed}"
    );
    sample.write("api/input.txt", "a change under a computed program");
    run(&sample, "fresh");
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
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    let expected: BTreeMap<String, String> = [
        ("api/input.txt", "target.ui reads"),
        ("web/README.md", "boundary.front include"),
        ("web/dist/out", "boundary.front include"),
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
    assert_eq!(
        lines,
        [
            r#"include = ["web/README.md", "web/dist/out"]"#,
            r#"reads = ["api/input.txt"]"#
        ]
    );
    let out = sample
        .kept_command()
        .args(["check", "--reads", "ui"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("commit these lines in .fastgate/boundaries/front.toml:\n\n# at the top of the file, above its first [table]\ninclude = [\"web/README.md\", \"web/dist/out\"]"),
        "{text}"
    );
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

/// The watch begins before the steps, so what only a step reads is named too. What a step made and
/// the target reads is its declared output, which counts already.
#[test]
fn a_file_that_only_a_step_reads_is_named() {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        r#"
[boundary.front]
paths = ["web/**"]
[step.schema]
command = ["sh", "-c", "mkdir -p web/dist && cat web/input api/schema.sql > web/dist/out"]
outputs = ["web/dist/**"]
[target.ui]
boundary = "front"
runner = "command"
command = ["sh", "-c", "cat web/dist/out > /dev/null"]
needs = ["schema"]
"#,
    );
    sample.write(".gitignore", "/web/dist/\n");
    sample.write("web/input", "own");
    sample.write("api/schema.sql", "the other lane's");
    commit(sample.dir.path(), "a step before the target");
    let expected: BTreeMap<String, String> =
        [("api/schema.sql".to_owned(), "target.ui reads".to_owned())].into();
    for made in ["for the first time", "again"] {
        let (doc, exit) = audit(&sample, "ui");
        assert_eq!(exit, 0, "{made}: {doc}");
        assert_eq!(doc["reads"]["complete"], true, "{made}: {doc}");
        assert_eq!(doc["reads"]["run"]["status"], "passed", "{made}: {doc}");
        assert_eq!(named(&doc), expected, "{made}: {doc}");
    }
}

/// With `docs = "include"` every tracked doc counts like any other file, so a read of one is not
/// reported; the files the key still leaves out are.
#[test]
fn with_docs_included_a_tracked_doc_is_counted_and_not_reported() {
    let sample = project_with(
        "web/README.md api/input.tx?",
        "[boundaries]\ndocs = \"include\"\n",
    );
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    let expected: BTreeMap<String, String> =
        [("api/input.txt".to_owned(), "target.ui reads".to_owned())].into();
    assert_eq!(named(&doc), expected, "{doc}");
}

/// A tracked doc that a test reads and the config does not name is not counted. The line for a
/// boundary goes at the top of its own file, which has no table of its name. Committed, it counts
/// the doc.
#[test]
fn an_include_is_printed_for_the_boundarys_own_file() {
    let sample = project("web/README.m?");
    run(&sample, "fresh");
    sample.write("web/README.md", "not counted yet");
    run(&sample, "reused");
    let file = ".fastgate/boundaries/front.toml";
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    let lines = doc["reads"]["lines"].as_array().unwrap();
    let [line] = lines.as_slice() else {
        panic!("one line: {doc}");
    };
    let include = "include = [\"web/README.md\"]";
    assert_eq!(
        (&line["file"], &line["section"], &line["line"]),
        (&Value::from(file), &Value::Null, &Value::from(include)),
        "{doc}"
    );
    assert_eq!(line["table"], "boundary.front", "{doc}");
    let out = sample
        .kept_command()
        .args(["check", "--reads", "ui"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let wanted = format!(
        "commit these lines in {file}:\n\n# at the top of the file, above its first [table]\n{include}\n"
    );
    assert!(text.contains(&wanted), "{text}");
    let held = std::fs::read_to_string(sample.dir.path().join(file)).unwrap();
    sample.write(file, &format!("{include}\n{held}"));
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
    let (doc, exit) = audit(&sample, "ui");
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

/// A target that does not exist, or no name, is a usage error.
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
            .args(["check", "--reads", "ui"])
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

/// Task C (new form): the watch begins before the recipes, so what only a recipe reads is named
/// too, both on the first run and when run again. What the recipe made and the check reads is in
/// its `writes`, which count already.
#[test]
fn a_file_that_only_a_recipe_reads_is_named() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = std::fs::remove_dir_all(root.join(".fastgate"));
    let _ = std::fs::remove_file(root.join("fastgate.toml"));
    sample.write(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
    sample.write(
        ".fastgate/boundaries/front.yaml",
        "paths: ['web/**']\ncustom:\n  ui:\n    type: test\n    recipes: [schema]\n    \
         run: [sh, -c, 'cat web/dist/out > /dev/null']\n    reads: []\n",
    );
    sample.write(
        ".fastgate/recipes/schema.yaml",
        "run: [sh, -c, 'mkdir -p web/dist && cat web/input api/schema.sq? > web/dist/out']\n\
         reads: [web/input]\nwrites: ['web/dist/**']\n",
    );
    sample.write(".gitignore", "/web/dist/\n");
    sample.write("web/input", "own");
    sample.write("api/schema.sql", "the other lane's");
    commit(root, "a recipe before the check");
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
