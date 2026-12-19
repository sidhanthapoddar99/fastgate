use super::{audit, commit, conforms, document, files, named, project};

/// The key budget counts entries. The audit watch counts folders. A large
/// directory can exceed the first and still fit easily in the second.
#[test]
fn an_audit_keeps_opens_when_the_ignored_inventory_exceeds_its_budget() {
    let sample = project("web/huge/input api/input.txt web/huge/*.bin");
    sample.write(".gitignore", "/web/huge/\n");
    sample.write("web/huge/input", "input");
    let token = "private-audit-budget-1841";
    sample.write(&format!("web/huge/{token}.bin"), "private");
    let huge = sample.dir.path().join("web/huge");
    for n in 0..50_000 {
        std::fs::File::create(huge.join(n.to_string())).unwrap();
    }
    commit(
        sample.dir.path(),
        "ignored folder larger than the key budget",
    );
    let out = sample
        .kept_command()
        .args(["check", "--json", "--reads", "ui"])
        .env("GITHUB_TOKEN", token)
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    conforms(&sample, &["check"], &doc);
    let reads = &doc["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert_eq!(reads["complete"], false, "{doc}");
    assert!(!reads["gaps"].as_array().unwrap().is_empty(), "{doc}");
    let paths = reads["unclassified"]
        .as_array()
        .expect("observed paths without a key");
    for path in ["web/huge/input", "api/input.txt"] {
        assert!(paths.iter().any(|p| p == path), "{doc}");
    }
    assert!(reads["lines"].as_array().unwrap().is_empty(), "{doc}");
    assert_eq!(reads["protected"], 1, "{doc}");
    assert!(!doc.to_string().contains(token));
    let cache = sample.home.path().join("fastgate/cache");
    assert!(!files(&cache).keys().any(|name| name.contains("pass-")));
}

#[test]
fn an_audit_sees_source_beside_build_output_under_a_valid_cache_tag() {
    let sample = project("web/dist/view/input.txt");
    sample.write(
        "web/dist/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );
    sample.write("web/dist/view/input.txt", "source");
    let (doc, exit) = audit(&sample, "ui");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        named(&doc)
            .get("web/dist/view/input.txt")
            .map(String::as_str),
        Some("boundary.front include"),
        "{doc}"
    );
}
