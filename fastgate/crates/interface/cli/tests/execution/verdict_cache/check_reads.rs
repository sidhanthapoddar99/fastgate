//! `fastgate check --reads <target>`: one fresh run under a watch of the whole checkout, which
//! names each file the target opened that its pass does not count, and changes no pass.

use crate::common::{Sample, commit, conforms, document};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// `ui` in `front`, which uses `shared`, reads with `cat` the files `reads` names. `back` is another
/// lane. Git ignores `web/dist/` and `web/.cache/`, a cache by its name.
fn project(reads: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!(
            r#"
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
command = ["cat", "api/input"]
"#
        ),
    );
    sample.write(".gitignore", "/web/dist/\n/web/.cache/\n");
    for path in [
        "web/input",
        "web/README.md",
        "api/input",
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

fn run(sample: &Sample, expected: &str) -> Value {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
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

/// A tracked doc in the lane, a tracked file in another lane and an ignored file in the lane are
/// each named with the line that counts them; a file the key counts and a cache's file are not.
#[test]
fn the_report_names_each_file_the_pass_leaves_out_with_its_line() {
    let reads = "web/input web/README.md api/input lib/input web/dist/out web/.cache/entry";
    let sample = project(reads);
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    let expected: BTreeMap<String, String> = [
        ("api/input", "target.ui reads"),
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
            ("api/input", "listed", false),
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
            r#"reads = ["api/input"]"#
        ]
    );
    let out = sample
        .kept_command()
        .args(["check", "--reads", "ui"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("[boundary.front]\ninclude = [\"web/README.md\", \"web/dist/out\"]"),
        "{text}"
    );
    assert!(text.contains("another program"), "{text}");
}

/// Every file of `folder`, by its path below it, with its bytes.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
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

/// The audit answers from no pass, stores none and keeps nothing a later run reads: the stored
/// passes are the same after it, and the pass stored before is still reused.
#[test]
fn the_report_changes_no_pass() {
    let sample = project("web/input web/README.md");
    run(&sample, "fresh");
    let cache = sample.home.path().join("fastgate/cache");
    let before = files(&cache);
    assert!(
        before.keys().any(|name| name.contains("pass-")),
        "{:?}",
        before.keys()
    );
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["reads"]["run"]["status"], "passed", "{doc}");
    let after = files(&cache);
    let kept = |files: &BTreeMap<String, Vec<u8>>| -> BTreeMap<String, Vec<u8>> {
        let passes = files
            .iter()
            .filter(|(name, _)| !name.contains("index-") && !name.contains("hints"));
        passes
            .map(|(name, bytes)| (name.clone(), bytes.clone()))
            .collect()
    };
    assert_eq!(
        kept(&before).keys().collect::<Vec<_>>(),
        kept(&after).keys().collect::<Vec<_>>()
    );
    let (before, after) = (kept(&before), kept(&after));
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
