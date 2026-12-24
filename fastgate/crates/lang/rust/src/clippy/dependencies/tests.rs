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
fn a_library_and_its_test_build_read_their_shared_modules_once() {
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
    let inputs = read(
        &root,
        &root,
        &build,
        &[artifact(&library, false), artifact(&tests, true)],
        (Path::new("rustc"), 2),
    )
    .unwrap();
    assert_eq!(modules::outline::tests::reads(&root), 2);
    assert_eq!(inputs.checked, ["src/child.rs", "src/lib.rs"]);
    assert_eq!(inputs.read, ["src/child.rs", "src/lib.rs"]);
}

/// Every source is read ahead of the walk, so the rule against credential files holds there too.
#[test]
fn a_credential_name_in_dep_info_is_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let build = root.join("target");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(&build).unwrap();
    let lib = "#[path = \".env.rs\"]\nmod named;\n";
    fs::write(root.join("src/lib.rs"), lib).unwrap();
    fs::write(root.join("src/.env.rs"), "").unwrap();
    let library = build.join("libfixture-0123.rmeta");
    fs::write(&library, "").unwrap();
    let sidecar = "out: src/lib.rs src/.env.rs\n";
    fs::write(build.join("fixture-0123.d"), sidecar).unwrap();
    let artifacts = [artifact(&library, false)];
    let inputs = read(&root, &root, &build, &artifacts, (Path::new("rustc"), 2)).unwrap();
    assert_eq!(
        modules::outline::tests::reads(&root),
        1,
        "only the crate root"
    );
    assert_eq!(inputs.checked, ["src/lib.rs"]);
}

/// A module behind `cfg(target_os = ...)` is credited by the build whose target sets it, which
/// Cargo's locked profile folder names, and by no other.
#[test]
fn a_module_gated_by_its_target_is_credited_by_that_target_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let build = root.join("target");
    fs::create_dir_all(root.join("src")).unwrap();
    let gate = if cfg!(windows) { "windows" } else { "unix" };
    fs::write(
        root.join("src/lib.rs"),
        format!("#[cfg({gate})]\nmod child;\n"),
    )
    .unwrap();
    fs::write(root.join("src/child.rs"), "").unwrap();
    let credited = |profile: &str| {
        let deps = build.join(profile).join("deps");
        fs::create_dir_all(&deps).unwrap();
        fs::write(build.join(profile).join(".cargo-lock"), "").unwrap();
        let output = deps.join("libfixture-0123.rmeta");
        fs::write(&output, "").unwrap();
        fs::write(
            deps.join("fixture-0123.d"),
            "out: src/lib.rs src/child.rs\n",
        )
        .unwrap();
        let artifacts = [artifact(&output, false)];
        read(&root, &root, &build, &artifacts, (Path::new("rustc"), 2))
            .unwrap()
            .checked
    };
    assert_eq!(credited("debug"), ["src/child.rs", "src/lib.rs"]);
    let other = if cfg!(windows) {
        "x86_64-unknown-linux-gnu"
    } else {
        "x86_64-pc-windows-msvc"
    };
    assert_eq!(credited(&format!("{other}/debug")), ["src/lib.rs"]);
}

/// A crate that allows `explicit_builtin_cfgs_in_flags` can set a name its target leaves unset
/// with `--cfg`, from its rustflags or its build script. A `not(<name>)` module then did not
/// compile, though the build read its file as text, so it earns no credit. Cargo's records of the
/// unit say whether that can be, and a unit with no record could have.
#[test]
fn a_module_behind_an_absent_target_name_needs_a_build_that_sets_no_such_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let build = root.join("target");
    let absent = if cfg!(windows) { "unix" } else { "windows" };
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("#[cfg(not({absent}))]\nmod child;\nconst _: &str = include_str!(\"child.rs\");\n"),
    )
    .unwrap();
    fs::write(root.join("src/child.rs"), "").unwrap();
    fs::create_dir_all(build.join("debug")).unwrap();
    fs::write(build.join("debug/.cargo-lock"), "").unwrap();
    let credited = |unit: &str, rustflags: Option<&str>, script: Option<&str>| {
        let package = build.join("debug/build/fixture");
        let unit = package.join(unit);
        fs::create_dir_all(unit.join("out")).unwrap();
        let output = unit.join("out/libfixture-0123.rmeta");
        fs::write(&output, "").unwrap();
        let sidecar = "out: src/lib.rs src/child.rs\n";
        fs::write(unit.join("out/fixture-0123.d"), sidecar).unwrap();
        if let Some(flags) = rustflags {
            fs::create_dir_all(unit.join("fingerprint")).unwrap();
            let record = format!("{{\"rustc\":1,\"rustflags\":{flags}}}");
            fs::write(unit.join("fingerprint/lib-fixture.json"), record).unwrap();
        }
        if let Some(lines) = script {
            fs::create_dir_all(package.join("script/run")).unwrap();
            fs::write(package.join("script/run/stdout"), lines).unwrap();
        }
        read(
            &root,
            &root,
            &build,
            &[artifact(&output, false)],
            (Path::new("rustc"), 2),
        )
        .unwrap()
        .checked
    };
    let both = ["src/child.rs", "src/lib.rs"];
    assert_eq!(credited("plain", Some("[\"-D\",\"warnings\"]"), None), both);
    let flag = format!("[\"--cfg\",\"{absent}\",\"-A\",\"explicit_builtin_cfgs_in_flags\"]");
    assert_eq!(credited("flagged", Some(&flag), None), ["src/lib.rs"]);
    let joined = format!("[\"--cfg={absent}\"]");
    assert_eq!(credited("joined", Some(&joined), None), ["src/lib.rs"]);
    assert_eq!(credited("unrecorded", None, None), ["src/lib.rs"]);
    // rustc reads more flags from a file named after `@`, which the record does not show.
    let response = "[\"@flags.txt\"]";
    assert_eq!(credited("response", Some(response), None), ["src/lib.rs"]);
    let named = "[\"--cfg\",\"@flags.txt\"]";
    assert_eq!(credited("named", Some(named), None), ["src/lib.rs"]);
    let script = format!("cargo::rustc-cfg={absent}\n");
    assert_eq!(
        credited("scripted", Some("[]"), Some(&script)),
        ["src/lib.rs"]
    );
}
