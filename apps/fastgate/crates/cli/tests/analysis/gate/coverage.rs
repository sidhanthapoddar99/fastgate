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

#[test]
fn rejected_typescript_config_stops_the_ladder_with_exit_one() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let tsc = root.join("app/tsc");
    let original = fs::read_to_string(&tsc).unwrap();
    fs::write(
        tsc,
        format!(
            r#"if [ "$1" != --version ] && grep -q bogus tsconfig.json; then
    printf "tsconfig.json(1,1): error TS6046: unsupported target\n"
    exit 1
fi
{original}"#
        ),
    )
    .unwrap();
    git(
        root,
        &["commit", "-qam", "allow a rejected TypeScript project"],
    );
    fs::write(
        root.join("app/tsconfig.json"),
        r#"{"compilerOptions":{"target":"bogus"}}"#,
    )
    .unwrap();
    fs::write(root.join("app/a.ts"), "export const changed = 1;\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[1..], ["failed", "not-run", "not-run"]);
    assert!(doc.to_string().contains("TS6046"));
    assert!(!doc.to_string().contains("FG9016"));
}

#[test]
fn a_format_pass_cannot_supply_lint_coverage() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let fmt = include_str!("../../../../lint/tests/fakes/oxfmt.sh")
        .replace(">> calls.log", ">> .git/oxfmt.calls");
    fs::write(root.join("oxfmt"), fmt).unwrap();
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "{CONFIG}{}",
            r#"
[[gate-coverage-exempt]]
paths = ["outside.ts"]
rungs = ["typecheck"]
reason = "This case isolates lint."

[target.format]
runner = "oxfmt"
rung = "format"
version = "0.80.0"
launcher = ["sh"]
executable = "./oxfmt"
paths = ["outside.ts"]
reads = ["outside.ts"]
"#
        ),
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "declare a formatter outside the linter"],
    );
    fs::write(root.join("outside.ts"), "export const value = 1;\n").unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(statuses(&doc)[0], "could-not-run", "{doc}");
    assert_eq!(
        doc["rungs"][0]["details"]["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["name"] == "format")
            .unwrap()["status"],
        "passed"
    );
    assert!(
        doc["rungs"][0]["details"]["diagnostics"]
            .to_string()
            .contains("outside.ts")
    );
}

fn javascript_config(root: &str, project: &str) -> String {
    let config = CONFIG
        .replace(
            "root = \"app\"\nversion = \"7.0.2\"",
            &format!("root = \"{root}\"\nversion = \"7.0.2\""),
        )
        .replace(
            "project-file = \"tsconfig.json\"",
            &format!("project-file = \"{project}\""),
        );
    format!(
        "{config}{}",
        r#"
[[rule]]
paths = ["**/*.js"]
ignore = true

[[gate-coverage-exempt]]
paths = ["**/*.js"]
rungs = ["lint"]
reason = "These fixtures isolate typechecking."
"#
    )
}

#[test]
fn javascript_coverage_normalizes_the_checker_root() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("app/tsconfig.scripts.json"),
        r#"{"compilerOptions":{"checkJs":true}}"#,
    )
    .unwrap();
    for (r, file) in [
        (".", "./app/tsconfig.scripts.json"),
        ("./app", "./tsconfig.scripts.json"),
        ("app/", "./tsconfig.scripts.json"),
    ] {
        fs::write(root.join("fastgate.toml"), javascript_config(r, file)).unwrap();
        git(root, &["add", "fastgate.toml", "app/tsconfig.scripts.json"]);
        git(root, &["commit", "-qm", "scope a JavaScript project"]);
        fs::write(
            root.join("app/unchecked.js"),
            "// no automatic unit selected for this path\n",
        )
        .unwrap();
        let doc = gate(&sample, &["--changed"], 3);
        assert_eq!(statuses(&doc)[1], "could-not-run");
        let rung = &doc["rungs"][1]["details"];
        assert_eq!(rung["outcome"], "could-not-run");
        assert!(rung["diagnostics"].to_string().contains("app/unchecked.js"));
    }
}

#[test]
fn unrelated_or_opt_in_projects_do_not_require_javascript_typechecking() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("apps/web")).unwrap();
    fs::create_dir(root.join("scripts")).unwrap();
    for (path, config) in [
        (
            "scripts/tsconfig.json",
            r#"{"compilerOptions":{"checkJs":true}}"#,
        ),
        (
            "tsconfig.scripts.json",
            r#"{"compilerOptions":{"checkJs":true},"include":["scripts/**/*.js"]}"#,
        ),
        (
            "apps/web/tsconfig.opt-in.json",
            r#"{"compilerOptions":{"checkJs":true}}"#,
        ),
        (
            "apps/web/tsconfig.json",
            r#"{"compilerOptions":{"checkJs":false}}"#,
        ),
    ] {
        fs::write(root.join(path), config).unwrap();
    }
    let opt_in = r#"
[target.opt-in-types]
runner = "tsc"
rung = "typecheck"
root = "apps/web"
selection = "opt-in"
version = "7.0.2"
project-file = "tsconfig.opt-in.json"
"#;
    for (project, extra, remove_nearby_config) in [
        ("scripts/tsconfig.json", "", false),
        ("tsconfig.scripts.json", "", true),
        ("tsconfig.scripts.json", opt_in, false),
    ] {
        if remove_nearby_config {
            fs::remove_file(root.join("apps/web/tsconfig.json")).unwrap();
            git(root, &["add", "-u", "apps/web"]);
        }
        let config = format!("{}{extra}", javascript_config("", project));
        fs::write(root.join("fastgate.toml"), config).unwrap();
        git(
            root,
            &[
                "add",
                "fastgate.toml",
                "apps/web",
                ":!apps/web/vite.config.js",
                "scripts/tsconfig.json",
                "tsconfig.scripts.json",
            ],
        );
        git(
            root,
            &["commit", "-qm", "configure unrelated JavaScript projects"],
        );
        fs::write(root.join("apps/web/vite.config.js"), "export default {};\n").unwrap();
        let doc = gate(&sample, &["--changed"], 0);
        assert_eq!(statuses(&doc)[1], "no-work");
    }
}

#[test]
fn a_cancelled_hook_preserves_exit_130_and_its_finding() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"gate-check = ["sh", "-c", "echo stopping >&2; exit 130"]
{CONFIG}"#
        ),
    )
    .unwrap();
    git(root, &["commit", "-qam", "declare an interruptible hook"]);
    let doc = gate(&sample, &["--changed"], 130);
    assert_eq!(statuses(&doc)[3], "interrupted");
    let check = &doc["rungs"][3]["details"];
    assert!(check["diagnostics"].to_string().contains("stopping"));
    assert!(!check["diagnostics"].to_string().contains("FG1999"));
}
