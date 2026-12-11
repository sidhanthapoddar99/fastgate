use super::*;
use std::fs;

fn artifact(output: &Path, test: bool) -> ClippyArtifact {
    ClippyArtifact {
        source: "src/lib.rs".into(),
        outputs: vec![output.display().to_string()],
        features: BTreeSet::new(),
        test,
    }
}

#[test]
fn a_library_and_its_test_build_parse_their_shared_modules_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let build = root.join("target");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(&build).unwrap();
    fs::write(root.join("src/lib.rs"), "mod child;\n").unwrap();
    fs::write(root.join("src/child.rs"), "pub fn child() {}\n").unwrap();
    let library = build.join("libfixture-0123.rmeta");
    let tests = build.join("fixture-4567");
    for (output, sidecar) in [(&library, "fixture-0123.d"), (&tests, "fixture-4567.d")] {
        fs::write(output, "").unwrap();
        fs::write(build.join(sidecar), "out: src/lib.rs src/child.rs\n").unwrap();
    }
    let before = modules::parses();
    let inputs = read(
        &root,
        &root,
        &build,
        &[artifact(&library, false), artifact(&tests, true)],
    )
    .unwrap();
    assert_eq!(modules::parses() - before, 2);
    assert_eq!(inputs.checked, ["src/child.rs", "src/lib.rs"]);
    assert_eq!(inputs.read, ["src/child.rs", "src/lib.rs"]);
}
