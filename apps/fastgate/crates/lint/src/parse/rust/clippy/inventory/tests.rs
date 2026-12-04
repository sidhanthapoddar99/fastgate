use super::*;

const ARTIFACT: &str = r#"{"reason":"compiler-artifact",
    "package_id":"registry+https://index.invalid/#dependency@1.2.3",
    "manifest_path":"/registry/dependency/Cargo.toml",
    "target":{"name":"dependency","kind":["lib"],"crate_types":["lib"],
        "edition":"2024","src_path":"/registry/dependency/src/lib.rs",
        "doc":true,"doctest":true,"test":true},
    "profile":{"opt_level":"0","debuginfo":"line-tables-only","debug_assertions":true,
        "overflow_checks":true,"test":false},
    "features":["std"],"filenames":["/target/debug/deps/libdependency-abcdef.rmeta"],
    "executable":null,"fresh":true}"#;

const SCRIPT: &str = r#"{"reason":"build-script-executed",
    "package_id":"registry+https://index.invalid/#dependency@1.2.3",
    "linked_libs":["foo"],"linked_paths":["native=/target/debug/build/dependency/out"],
    "cfgs":["fast"],"env":[["STAMP","example-private-value"]],
    "out_dir":"/target/debug/build/dependency/out"}"#;

const FINISHED: &str = r#"{"reason":"build-finished","success":true}"#;

fn inventory(messages: &[&str]) -> Option<CargoInventory> {
    // Cargo emits one JSON message on each line.
    let stdout = messages
        .iter()
        .map(|record| record.replace('\n', " "))
        .collect::<Vec<_>>()
        .join("\n");
    CargoInventory::read(
        &stdout,
        Path::new("/workspace"),
        Path::new("/target"),
        usize::MAX,
    )
    .map(|(inventory, _)| inventory)
}

#[test]
fn a_clean_report_keeps_registry_artifacts_and_scoped_script_evidence() {
    let report = inventory(&[ARTIFACT, SCRIPT, FINISHED]).expect("completed Cargo inventory");
    assert_eq!(report.workspace, Path::new("/workspace"));
    assert_eq!(report.target_dir, Path::new("/target"));
    let [dependency] = report.artifacts.as_slice() else {
        panic!("expected the dependency artifact");
    };
    assert_eq!(dependency.fresh, Some(true));
    assert_eq!(
        dependency.target.source,
        Path::new("/registry/dependency/src/lib.rs")
    );
    assert_eq!(dependency.target.kind, ["lib"]);
    assert_eq!(
        dependency.outputs,
        [Path::new("/target/debug/deps/libdependency-abcdef.rmeta")]
    );
    assert_eq!(
        dependency.profile.debuginfo,
        CargoDebuginfo::Named("line-tables-only".into())
    );
    let [script] = report.build_scripts.as_slice() else {
        panic!("expected the build script");
    };
    assert_eq!(script.package_id, dependency.package_id);
    assert_eq!(script.env_names, BTreeSet::from(["STAMP".into()]));
    assert_eq!(
        script.out_dir,
        Path::new("/target/debug/build/dependency/out")
    );
    assert!(!format!("{script:?}").contains("example-private-value"));
}

#[test]
fn cargo_inventory_cannot_exceed_the_shared_allowance() {
    let output = format!("{}\n{FINISHED}", ARTIFACT.replace('\n', " "));
    let parse = |allowance| {
        CargoInventory::read(
            &output,
            Path::new("/workspace"),
            Path::new("/target"),
            allowance,
        )
    };
    let (_, bytes) = parse(usize::MAX).expect("inventory with room");
    assert!(parse(bytes - 1).is_none());
    assert!(parse(bytes).is_some());
}

#[test]
fn a_missing_fresh_flag_is_distinct_from_a_rebuild() {
    let missing = ARTIFACT.replace(r#","fresh":true"#, "");
    let rebuilt = ARTIFACT.replace(r#""fresh":true"#, r#""fresh":false"#);
    let report = inventory(&[&missing, &rebuilt, FINISHED]).expect("completed Cargo inventory");
    assert_eq!(report.artifacts[0].fresh, None);
    assert_eq!(report.artifacts[1].fresh, Some(false));
}

#[test]
fn an_incomplete_or_ambiguous_cargo_inventory_refuses_proof() {
    let contradictory = ARTIFACT.replace(r#""fresh":true"#, r#""fresh":"false""#);
    let relative = ARTIFACT.replace("/target/debug/deps", "debug/deps");
    let failed = r#"{"reason":"build-finished","success":false}"#;
    assert!(inventory(&[&contradictory, FINISHED]).is_none());
    assert!(inventory(&[&relative, FINISHED]).is_none());
    assert!(inventory(&[ARTIFACT, failed]).is_none());
    assert!(inventory(&[ARTIFACT]).is_none());
    assert!(inventory(&[FINISHED, ARTIFACT]).is_none());
}

#[test]
fn a_proof_only_field_cannot_change_the_cargo_verdict() {
    let artifact = ARTIFACT
        .replace("/registry/dependency/src/lib.rs", "/workspace/src/lib.rs")
        .replace(r#""fresh":true"#, r#""fresh":"false""#);
    assert!(inventory(&[&artifact, FINISHED]).is_none());
    let output = format!("{}\n{FINISHED}", artifact.replace('\n', " "));
    let selected = BTreeSet::from(["registry+https://index.invalid/#dependency@1.2.3".into()]);
    let place = crate::finding::Place {
        root: Path::new("/workspace"),
        cwd: Path::new("/workspace"),
    };
    let verdict = super::super::read(&output, place, &selected).expect("ordinary Cargo verdict");
    assert!(verdict.success);
    assert_eq!(verdict.packages, selected);
    assert_eq!(verdict.artifacts[0].source, "src/lib.rs");
}
