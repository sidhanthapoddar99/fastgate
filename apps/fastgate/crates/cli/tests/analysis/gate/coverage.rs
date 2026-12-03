use super::{CONFIG, code, fixture, gate, git, guard_off, statuses};
use std::fs;

#[test]
fn changed_source_requires_native_coverage_or_a_reasoned_exemption() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("outside.ts"), "export const outside = 1;\n").unwrap();
    let uncovered = gate(&sample, &["--changed"], 3);
    assert_eq!(
        statuses(&uncovered)[..2],
        ["could-not-run", "could-not-run"]
    );
    for rung in &uncovered["rungs"].as_array().unwrap()[..2] {
        let diagnostics = rung["details"]["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| {
                d["code"] == "FG9016"
                    && d["notes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|note| note == "outside.ts")
            }),
            "{rung}"
        );
    }

    let exemption = r#"
[[gate-coverage-exempt]]
paths = ["outside.ts"]
rungs = ["lint", "typecheck"]
reason = "This fixture deliberately leaves the sample outside the app's checks."
"#;
    fs::write(root.join("fastgate.toml"), format!("{CONFIG}{exemption}")).unwrap();
    let exempt = gate(&sample, &["--changed"], 0);
    assert_eq!(statuses(&exempt)[..2], ["passed", "passed"]);

    fs::write(
        root.join("fastgate.toml"),
        format!(
            "{CONFIG}{}",
            exemption
                .lines()
                .filter(|line| !line.starts_with("reason"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
    let (doc, out) = sample.json_env(&["check"], &[]);
    assert_eq!(code(&out), 2, "{doc}");
    assert!(doc["diagnostics"].to_string().contains("reason"), "{doc}");
}

#[test]
fn ignored_documentation_stays_no_work() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!("{CONFIG}\n[[rule]]\npaths = [\"**/*.md\"]\nignore = true\n"),
    )
    .unwrap();
    git(root, &["commit", "-qam", "scope documentation"]);
    fs::write(root.join("README.md"), "documentation only\n").unwrap();
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
}

#[test]
fn repository_hook_keeps_the_full_log_and_the_last_finding() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!("gate-check = [\"sh\", \"check.sh\"]\n{CONFIG}"),
    )
    .unwrap();
    fs::write(root.join("check.sh"), "printf 'head\\n'; head -c 300000 /dev/zero | tr '\\000' x; printf '\\nlast decisive finding\\n' >&2; exit 1\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "declare the repository check"]);
    let doc = gate(&sample, &["--changed"], 1);
    let check = &doc["rungs"][3]["details"];
    let log = fs::read_to_string(check["hook_log"].as_str().expect("hook log path")).unwrap();
    assert_eq!(
        log,
        format!("head\n{}\nlast decisive finding\n", "x".repeat(300_000))
    );
    let diagnostics = check["diagnostics"].to_string();
    assert!(diagnostics.contains("last decisive finding"));
    assert!(diagnostics.contains(&format!("{} bytes omitted", log.len() - 4000)));
}
