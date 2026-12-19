use super::{Sample, audit, commit, conforms, named};

const GROUP: &str = r#"
[boundary.src]
paths = ["**"]
[target.both]
boundary = "src"
runner = "parts"
parts = ["first", "second"]
[target.first]
boundary = "src"
selection = "opt-in"
runner = "command"
command = ["sh", "first.sh"]
[target.second]
boundary = "src"
selection = "opt-in"
runner = "command"
command = ["sh", "second.sh"]
"#;

#[test]
fn an_unkeyed_audit_reports_every_docker_refused_part() {
    let sample = Sample::new();
    sample.write("fastgate.toml", GROUP);
    for name in ["first", "second"] {
        // Reuse refuses the Docker reference. Nothing calls Docker at execution time.
        sample.write(
            &format!("{name}.sh"),
            &format!("if false; then docker info; fi\ncat {name}.txt >/dev/null\n"),
        );
        sample.write(&format!("{name}.txt"), "input");
    }
    commit(sample.dir.path(), "two parts that always run");
    let (doc, exit) = audit(&sample, "both");
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    let reads = &doc["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert_eq!(reads["complete"], false, "{doc}");
    let paths = reads["unclassified"].as_array().unwrap();
    let gaps = reads["gaps"].to_string();
    for name in ["first", "second"] {
        let file = format!("{name}.txt");
        assert!(paths.iter().any(|p| p == &file), "{doc}");
        assert!(gaps.contains(name), "{doc}");
    }
    assert!(reads["lines"].as_array().unwrap().is_empty(), "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG2056"),
        "{doc}"
    );
}

#[test]
fn an_unkeyed_audit_keeps_findings_beside_a_part_that_forbids_reuse() {
    let sample = Sample::new();
    sample.write("fastgate.toml", &format!("{GROUP}cache-inputs = 'never'\n"));
    sample.write("first.sh", "cat README.md >/dev/null");
    sample.write("second.sh", "cat choice.txt >/dev/null");
    sample.write("README.md", "omitted");
    sample.write("choice.txt", "unclassified");
    commit(sample.dir.path(), "one part refuses reuse before lookup");
    let (doc, exit) = audit(&sample, "both");
    assert_eq!(exit, 0, "{doc}");
    let reads = &doc["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert_eq!(reads["complete"], false, "{doc}");
    let findings = named(&doc);
    assert!(findings.contains_key("README.md"), "{doc}");
    assert!(!findings.contains_key("choice.txt"), "{doc}");
    assert!(reads["gaps"].to_string().contains("second"), "{doc}");
    // The two parts may overlap. The kernel names the file but not its reader.
    let opens = reads["unclassified"]
        .as_array()
        .expect("the refused part was watched");
    assert!(opens.iter().any(|path| path == "choice.txt"), "{doc}");
}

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
