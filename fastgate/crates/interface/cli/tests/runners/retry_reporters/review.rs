use super::{Sample, fs, vitest_args, vitest_project, write};
use std::process::Command;

#[test]
#[ignore = "requires node and FG_RETRY_VITEST_MODULES from the pinned Vitest install"]
fn vitest_without_a_fastgate_path_leaves_the_project_report_alone() {
    let fixture = vitest_project();
    write(
        &fixture,
        "vitest.config.mjs",
        "export default { test: { outputFile: { junit: 'project.xml' } } };",
    );
    for path in [None, Some(""), Some("  ")] {
        write(&fixture, "project.xml", "project report\n");
        standalone_vitest(&fixture, path, &[]);
        let project = fs::read_to_string(fixture.dir.path().join("project.xml")).unwrap();
        assert_eq!(project, "project report\n", "FASTGATE_JUNIT={path:?}");
        assert!(!fixture.dir.path().join(".vitest/junit").exists());
    }
}

#[test]
#[ignore = "requires node and FG_RETRY_VITEST_MODULES from the pinned Vitest install"]
fn vitest_retry_properties_are_private_to_the_fastgate_report() {
    let fixture = vitest_project();
    write(
        &fixture,
        "peer-reporter.mjs",
        include_str!("peer-reporter.mjs"),
    );
    standalone_vitest(
        &fixture,
        Some("fastgate.xml"),
        &[
            "--reporter=./peer-reporter.mjs",
            "--reporter=junit",
            "--outputFile.junit=peer.xml",
        ],
    );
    for (file, expected) in [("fastgate.xml", true), ("peer.xml", false)] {
        let xml = fs::read_to_string(fixture.dir.path().join(file)).unwrap();
        assert_eq!(xml.contains("fastgate.retries"), expected, "{file}: {xml}");
    }
}

fn standalone_vitest(fixture: &Sample, path: Option<&str>, extra: &[&str]) {
    let mut command = Command::new("node");
    command
        .current_dir(fixture.dir.path())
        .args(&vitest_args()[1..])
        .args(extra)
        .env_remove("FASTGATE_JUNIT");
    if let Some(path) = path {
        command.env("FASTGATE_JUNIT", path);
    }
    let out = command.output().expect("run Vitest");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
