use super::{Sample, audit, commit, conforms, named};

/// Run real parts through the worker handoff. The second opens an input at the same path
/// after moving its parent, then puts the original tree back.
#[test]
fn a_part_losing_its_watch_keeps_the_other_parts_findings() {
    let sample = Sample::new();
    sample.write("fastgate.toml", r#"
[boundary.source]
paths = ["src/**"]
[target.both]
boundary = "source"
runner = "parts"
parts = ["first", "second"]
[target.first]
boundary = "source"
selection = "opt-in"
runner = "command"
command = ["sh", "-c", "cat data/*.txt > /dev/null"]
[target.second]
boundary = "source"
selection = "opt-in"
runner = "command"
command = ["sh", "-ec", "mv data/current data/old; mkdir data/current; echo replacement > data/current/input; cat data/current/input; rm data/current/input; rmdir data/current; mv data/old data/current"]
"#);
    sample.write("src/input", "declared");
    sample.write(".gitignore", "/data/\n");
    sample.write("data/first.txt", "earlier");
    sample.write("data/current/input", "original");
    commit(sample.dir.path(), "two audited parts");
    let (doc, exit) = audit(&sample, "both");
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    assert_eq!(doc["reads"]["run"]["status"], "passed", "{doc}");
    assert!(named(&doc).contains_key("data/first.txt"), "{doc}");
    assert_eq!(doc["reads"]["complete"], false, "{doc}");
    assert_eq!(doc["reads"]["lost_events"], false, "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG2056"),
        "{doc}"
    );
}
