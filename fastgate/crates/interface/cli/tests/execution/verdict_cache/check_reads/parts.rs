use super::{Sample, audit, commit, conforms, named};

const TWO_ROOTS: &str = "\
language: go
paths: ['**']
root: [first, second]
lint: false
format: false
typecheck: false
env: { GOENV: 'off', GOFLAGS: '', GOTOOLCHAIN: local }
test:
  both:
    wrap: [sh, wrap.sh]
";

fn write_go_roots(sample: &Sample) {
    for name in ["first", "second"] {
        sample.write(
            &format!("{name}/go.mod"),
            &format!("module example.test/{name}\n\ngo 1.24\n"),
        );
        sample.write(
            &format!("{name}/ok_test.go"),
            "package ok\nimport \"testing\"\nfunc TestOk(t *testing.T) {}\n",
        );
    }
}

#[test]
fn an_unkeyed_audit_reports_every_docker_refused_part() {
    let sample = Sample::with_config(&[("boundaries/src.yaml", TWO_ROOTS)]);
    write_go_roots(&sample);
    for name in ["first", "second"] {
        // Reuse refuses the Docker reference. Nothing calls Docker at execution time.
        sample.write(
            &format!("{name}/wrap.sh"),
            &format!("if false; then docker info; fi\ncat ../{name}.txt >/dev/null\nexec \"$@\"\n"),
        );
        sample.write(&format!("{name}.txt"), "input");
    }
    commit(sample.dir.path(), "two parts that always run");
    let (doc, exit) = audit(&sample, "src.both");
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

/// Run real parts through the worker handoff. The second opens an input at the same path
/// after moving its parent, then puts the original tree back.
#[test]
fn a_part_losing_its_watch_keeps_the_other_parts_findings() {
    let boundary = TWO_ROOTS
        .replace("['**']", "['src/**']")
        .replace("  both:\n    wrap: [sh, wrap.sh]\n", "  both: {}\n");
    let sample = Sample::with_config(&[("boundaries/source.yaml", &boundary)]);
    for name in ["first", "second"] {
        sample.write(
            &format!("{name}/go.mod"),
            &format!("module example.test/{name}\n\ngo 1.24\n"),
        );
    }
    sample.write(
        "first/ok_test.go",
        r#"package ok
import ("os"; "testing")
func TestOk(t *testing.T) {
    if _, err := os.ReadFile("../data/first.txt"); err != nil { t.Fatal(err) }
}
"#,
    );
    sample.write(
        "second/ok_test.go",
        r#"package ok
import ("os"; "testing")
func TestOk(t *testing.T) {
    if err := os.Rename("../data/current", "../data/old"); err != nil { t.Fatal(err) }
    if err := os.Mkdir("../data/current", 0o755); err != nil { t.Fatal(err) }
    if err := os.WriteFile("../data/current/input", []byte("replacement"), 0o644); err != nil { t.Fatal(err) }
    if _, err := os.ReadFile("../data/current/input"); err != nil { t.Fatal(err) }
    if err := os.Remove("../data/current/input"); err != nil { t.Fatal(err) }
    if err := os.Remove("../data/current"); err != nil { t.Fatal(err) }
    if err := os.Rename("../data/old", "../data/current"); err != nil { t.Fatal(err) }
}
"#,
    );
    sample.write("src/input", "declared");
    sample.write(".gitignore", "/data/\n");
    sample.write("data/first.txt", "earlier");
    sample.write("data/current/input", "original");
    commit(sample.dir.path(), "two audited parts");
    let (doc, exit) = audit(&sample, "source.both");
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
