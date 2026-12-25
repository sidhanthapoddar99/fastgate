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
        .args(["check", "--json", "--reads", "front.ui"])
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
    tagged_input("web/dist");
}

#[test]
fn a_nested_tag_stops_the_ordinary_watch_below_an_uncovered_root() {
    tagged_input("web/dist/view");
}

fn tagged_input(folder: &str) {
    let sample = project("web/dist/view/input.txt");
    sample.write(
        &format!("{folder}/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );
    sample.write("web/dist/view/input.txt", "source");
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        named(&doc)
            .get("web/dist/view/input.txt")
            .map(String::as_str),
        Some("custom.ui reads"),
        "{doc}"
    );
    let input = doc["reads"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "web/dist/view/input.txt")
        .unwrap();
    assert_eq!(input["counted_on_linux"], false, "{doc}");
}

#[test]
fn an_unclassified_non_utf8_open_counts_without_showing_a_lossy_name() {
    use std::os::unix::ffi::OsStrExt;

    let sample = project("web/inputs/*.bin web/inputs/out");
    sample.write(".gitignore", "/web/inputs/\n");
    sample.write("web/inputs/out", "source");
    commit(sample.dir.path(), "an ignored input folder");
    let name = std::ffi::OsStr::from_bytes(b"hidden-\xff.bin");
    std::fs::write(sample.dir.path().join("web/inputs").join(name), "private").unwrap();
    let (doc, exit) = audit(&sample, "front.ui");
    assert_eq!(exit, 0, "{doc}");
    let reads = &doc["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert_eq!(reads["protected"], 1, "{doc}");
    assert!(
        reads["unclassified"]
            .as_array()
            .is_some_and(|paths| paths.iter().any(|path| path == "web/inputs/out")),
        "{doc}"
    );
    assert!(!doc.to_string().contains("hidden-"), "{doc}");
}
