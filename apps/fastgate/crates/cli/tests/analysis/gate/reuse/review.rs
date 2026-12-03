//! Native tool reads and directory walks that change the gate's verdict.

use super::{RUN, fixture, gate, git, guard_off, recorded_gate};
use crate::common::{Sample, code, fx_shadow};
use serde_json::Value;
use std::{fs, path::Path};

const FRESH: &[&str] = &["--all", "--rerun"];

fn invoke(sample: &Sample, shadow: bool, exit: i32) -> Value {
    recorded_gate(sample, if shadow { FRESH } else { RUN }, exit)
}

fn prepare(sample: &Sample, shadow: bool) {
    if shadow {
        fx_shadow::enable(sample);
        invoke(sample, true, 0);
        return;
    }

    fx_shadow::enable_reuse(sample);
    for _ in 0..2 {
        let report = invoke(sample, false, 0);
        if [(0, 4), (1, 2)].into_iter().all(|(rung, units)| {
            report["rungs"][rung]["details"]["cache"]
                .as_array()
                .is_some_and(|notes| {
                    notes.len() == units && notes.iter().all(|note| note["decision"] == "hit")
                })
        }) {
            super::assert_decisions(&report, "hit", "hit");
            return;
        }
    }
    super::assert_decisions(&invoke(sample, false, 0), "hit", "hit");
}

fn shape(sample: &Sample, shadow: bool, doc: &Value, paths: &[(&str, &str)]) {
    let details = &doc["rungs"][0]["details"];
    for (unit, path) in paths {
        if shadow {
            fx_shadow::check_path(sample, details, "lint", unit, path);
        } else {
            let notes = details["cache"].as_array().unwrap();
            assert!(
                notes
                    .iter()
                    .any(|note| note["target"] == *unit && note["decision"] == "miss"),
                "expected a miss for {unit}: {notes:?}"
            );
        }
    }
}

fn unit<'a>(doc: &'a Value, target: &str) -> &'a Value {
    doc["rungs"][0]["details"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["name"] == target)
        .unwrap_or_else(|| panic!("{target} is absent from {doc}"))
}

fn require_failed(doc: &Value, target: &str) {
    assert_eq!(unit(doc, target)["status"], "failed", "{doc}");
}

fn write(root: &Path, path: &str, content: &str) {
    fs::write(root.join(path), content).unwrap();
}

#[test]
fn a_plugin_in_an_oxlint_override_can_change_the_verdict() {
    if guard_off() {
        return;
    }
    plugin_changes(false);
}

fn plugin_changes(shadow: bool) {
    let plugin = "app/generated/plugin.cjs";
    let sample = fixture(|root, _| {
        fs::create_dir(root.join("app/generated")).unwrap();
        write(
            root,
            "app/.oxlintrc.json",
            r#"{"overrides":[{"files":["*.ts"],"jsPlugins":[{"name":"audit","specifier":"./generated/plugin.cjs"}],"rules":{"audit/check":"error"}}]}"#,
        );
        write(root, plugin, "module.exports = { verdict: 'accept' };");
    });
    prepare(&sample, shadow);
    write(
        sample.dir.path(),
        plugin,
        "module.exports = { verdict: 'reject' };",
    );
    let doc = invoke(&sample, shadow, 1);
    require_failed(&doc, "app-lint");
    shape(&sample, shadow, &doc, &[("app-lint", plugin)]);
}

#[test]
fn new_ignored_mts_configs_change_both_ox_verdicts() {
    if guard_off() {
        return;
    }
    configs_appear(false);
}

fn configs_appear(shadow: bool) {
    let sample = fixture(|root, _| {
        write(
            root,
            "app/a.ts",
            "export const value = \"seed\"; debugger;\n",
        );
    });
    let root = sample.dir.path();
    for config in ["app/oxlint.config.mts", "app/oxfmt.config.mts"] {
        assert!(
            !root.join(config).try_exists().unwrap(),
            "{config} exists before warmup"
        );
    }
    prepare(&sample, shadow);
    write(
        root,
        "app/oxlint.config.mts",
        "export default { noDebugger: 'error' };",
    );
    write(
        root,
        "app/oxfmt.config.mts",
        "export default { singleQuote: true };",
    );
    let doc = invoke(&sample, shadow, 1);
    require_failed(&doc, "app-lint");
    require_failed(&doc, "app-format");
    shape(
        &sample,
        shadow,
        &doc,
        &[
            ("app-lint", "app/oxlint.config.mts"),
            ("app-format", "app/oxfmt.config.mts"),
        ],
    );
}

#[test]
fn typecheck_only_oxlint_cannot_report_a_lint_pass() {
    if guard_off() {
        return;
    }
    invalid_lint_mode(false);
}

fn invalid_lint_mode(shadow: bool) {
    let sample = fixture(|_, _| {});
    prepare(&sample, shadow);
    let config = sample.dir.path().join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        text.replace(
            "[target.app-lint]",
            "[target.app-lint]\nargs = ['--type-check-only']",
        ),
    )
    .unwrap();
    let args = if shadow {
        &["lint", "--no-cache", "app-lint"][..]
    } else {
        &["check"]
    };
    let (doc, out) = sample.json_env(args, &[("PATH", &fx_shadow::path(&sample))]);
    assert_eq!(code(&out), 2, "{doc}");
    assert_eq!(doc["exit_code"], 2, "{doc}");
    let diagnostics = doc["diagnostics"].to_string();
    assert!(
        diagnostics.contains("FG9008") && diagnostics.contains("type-check-only"),
        "{doc}"
    );
    if shadow {
        println!("app-lint rejected --type-check-only before a native unit could run (FG9008 / 2)");
    }
}

#[test]
fn a_tailwind_stylesheet_edit_changes_the_formatter_verdict() {
    if guard_off() {
        return;
    }
    stylesheet_changes(false);
}

fn stylesheet_changes(shadow: bool) {
    let sample = fixture(|root, _| {
        write(root, "app/a.ts", "export const style = 'bg-brand block';\n");
        write(
            root,
            "app/.oxfmtrc.json",
            r#"{"sortTailwindcss":{"stylesheet":"./theme.css"}}"#,
        );
        write(root, "app/theme.css", "@import \"tailwindcss\";\n");
    });
    prepare(&sample, shadow);
    write(
        sample.dir.path(),
        "app/theme.css",
        "@import \"tailwindcss\";\n@theme { --color-brand: #123456; }\n",
    );
    let doc = invoke(&sample, shadow, 1);
    require_failed(&doc, "app-format");
    shape(&sample, shadow, &doc, &[("app-format", "app/theme.css")]);
}

#[test]
fn a_custom_formatter_walk_detects_a_new_file_hidden_from_git() {
    if guard_off() {
        return;
    }
    hidden_file_appears(false);
}

fn hidden_file_appears(shadow: bool) {
    let sample = fixture(|root, config| {
        fs::create_dir(root.join("app/src")).unwrap();
        write(root, "app/src/a.ts", "export const clean = 1;\n");
        write(root, "app/rules.ignore", "");
        let target = "[target.app-format]";
        let (before, after) = config.split_once(target).unwrap();
        *config = format!(
            "{before}{target}\nargs = ['--ignore-path=rules.ignore']{}",
            after.replacen("paths = ['*.ts']", "paths = ['src']", 1)
        );
        let excludes = ".fixture-controls/global-ignore";
        write(root, excludes, "extra.ts\n");
        git(
            root,
            &[
                "config",
                "core.excludesFile",
                root.join(excludes).to_str().unwrap(),
            ],
        );
    });
    prepare(&sample, shadow);
    let root = sample.dir.path();
    write(root, "app/src/extra.ts", "export const ugly = 1;\n");
    git(root, &["check-ignore", "-q", "app/src/extra.ts"]);
    let doc = invoke(&sample, shadow, 3);
    assert_eq!(unit(&doc, "app-format")["status"], "not-run", "{doc}");
    let diagnostics = doc["rungs"][0]["details"]["diagnostics"].to_string();
    assert!(
        diagnostics.contains("FG9004")
            && diagnostics.contains("formatter reports disagree when checking the same files"),
        "{doc}"
    );
    shape(&sample, shadow, &doc, &[("app-format", "app/src/extra.ts")]);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_oxlint_plugin() {
    plugin_changes(true);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_ox_configs() {
    configs_appear(true);
}

#[test]
#[ignore = "requires queue admission for forced-fresh FX acceptance"]
fn fx_shadow_invalid_oxlint_mode() {
    invalid_lint_mode(true);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_oxfmt_stylesheet() {
    stylesheet_changes(true);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_oxfmt_hidden_file() {
    hidden_file_appears(true);
}

#[test]
fn an_oxlint_policy_can_change_behind_an_inherited_non_json_name() {
    if guard_off() {
        return;
    }
    let policy = "app/config/policy.json";
    let sample = fixture(|root, _| {
        fs::create_dir(root.join("app/config")).unwrap();
        write(root, "app/a.ts", "export const value = 1; debugger;\n");
        write(
            root,
            "app/.oxlintrc.json",
            r#"{"extends":["./config/lint.rules"]}"#,
        );
        write(
            root,
            "app/config/lint.rules",
            r#"{"extends":["./policy.json"]}"#,
        );
        write(root, policy, r#"{"rules":{"no-debugger":"off"}}"#);
    });
    gate(&sample, RUN, 0);
    write(
        sample.dir.path(),
        policy,
        r#"{"rules":{"no-debugger":"error"}}"#,
    );
    require_failed(&gate(&sample, RUN, 1), "app-lint");
}
