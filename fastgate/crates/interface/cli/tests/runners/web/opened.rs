//! Test files that keep their result. The stand-in gives the record that the tool's recorder would
//! have written, so these tests hold what fastgate does with one.

use super::*;
use serde_json::json;

const VITEST: &str = "runner = 'vitest'";

/// Two test files that read a file of their own, `one` and `two`.
struct Two(Project);

impl Two {
    fn new(target: &str) -> Self {
        let two = Self::with(target);
        let config = two.0.sample.dir.path().join("fastgate.toml");
        let text = std::fs::read_to_string(&config).expect("the config");
        two.edit(
            "fastgate.toml",
            &format!("{text}[cache]\nreuse = 'opened'\n"),
        );
        two
    }

    /// The same, without the setting that turns recording on.
    fn with(target: &str) -> Self {
        let project = Project::new(target);
        for name in ["b.test.ts", "one", "two"] {
            project.sample.write(name, "");
        }
        let two = Self(project);
        two.gives(&["a", "b"], "passed", &json!({}));
        two
    }

    /// The tool runs these test files with this outcome, and `shared` counts for both.
    fn gives(&self, files: &[&str], outcome: &str, shared: &Value) {
        let case = |file: &&str| {
            format!(
                r#"{{"t":"case","file":"{file}.test.ts","name":"works","outcome":"{outcome}","ms":1.5,"attempts":1}}"#
            )
        };
        let lines: Vec<_> = files.iter().map(case).collect();
        self.0
            .reports(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        self.0.ends(i32::from(outcome == "failed"), "");
        let tests = files.iter().map(|file| {
            let own = if *file == "a" { "one" } else { "two" };
            let path = format!("{file}.test.ts");
            (path.clone(), json!({"files": [path, own]}))
        });
        let tests: serde_json::Map<_, _> = tests.collect();
        self.records(&json!({"v": 1, "why": null, "shared": shared, "tests": tests}).to_string());
    }

    fn records(&self, text: &str) {
        write(self.0.bin.path(), "opened", text);
    }

    fn edit(&self, path: &str, text: &str) {
        self.0.sample.write(path, text);
    }

    /// The test files that the tool was told to leave out, the report's count, and the document.
    fn run(&self, args: &[&str]) -> (Vec<String>, Value, Value) {
        let _ = std::fs::remove_file(self.0.bin.path().join("plan"));
        let (doc, _) = self.0.run(args);
        let plan = std::fs::read_to_string(self.0.bin.path().join("plan"));
        let plan = plan.map_or(Value::Null, |text| serde_json::from_str(&text).unwrap());
        let left_out = serde_json::from_value(plan["kept"].clone()).unwrap_or_default();
        (left_out, doc["targets"][0]["kept_files"].clone(), doc)
    }
}

#[test]
fn only_the_test_file_that_an_edit_reaches_runs_and_the_pass_is_whole() {
    let two = Two::new(VITEST);
    let (left_out, kept, doc) = two.run(&[]);
    assert!(left_out.is_empty(), "{doc:#}");
    assert!(
        kept["why"].as_str().unwrap().contains("no earlier run"),
        "{kept}"
    );

    two.edit("one", "changed");
    two.gives(&["a"], "passed", &json!({}));
    let (left_out, kept, doc) = two.run(&[]);
    assert_eq!(left_out, ["b.test.ts"]);
    assert_eq!(
        kept,
        json!({"files": 1, "cases": 1, "always": 0, "why": null})
    );
    assert_eq!(
        (&doc["exit_code"], &doc["cases"]["passed"]),
        (&0.into(), &2.into()),
        "{doc:#}"
    );

    let (_, _, doc) = two.run(&[]);
    assert_eq!(doc["targets"][0]["cache"]["state"], "reused", "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc:#}");

    // Both keep their result over a file that neither opened.
    two.edit("three", "");
    two.gives(&[], "passed", &json!({}));
    assert_eq!(two.run(&[]).0, ["a.test.ts", "b.test.ts"]);
}

#[test]
fn a_red_test_file_runs_again_and_the_other_keeps_its_result() {
    let two = Two::new(VITEST);
    two.run(&[]);
    two.edit("one", "changed");
    two.gives(&["a"], "failed", &json!({}));
    let (left_out, _, doc) = two.run(&[]);
    assert_eq!(
        (left_out.len(), &doc["exit_code"]),
        (1, &1.into()),
        "{doc:#}"
    );
    two.edit("one", "repaired");
    two.gives(&["a"], "passed", &json!({}));
    assert_eq!(two.run(&[]).0, ["b.test.ts"]);
}

#[test]
fn what_counts_for_every_test_file_runs_them_all() {
    let shared = json!({"files": ["setup"]});
    for (path, why) in [
        ("setup", "`setup` changed"),
        ("tsconfig.json", "a config file or a link changed"),
        ("deep/.babelrc", "a config file or a link changed"),
    ] {
        let two = Two::new(VITEST);
        two.gives(&["a", "b"], "passed", &shared);
        two.run(&[]);
        two.edit(path, "{}");
        let (left_out, kept, doc) = two.run(&[]);
        assert!(left_out.is_empty(), "{path}: {doc:#}");
        assert!(
            kept["why"].as_str().unwrap().contains(why),
            "{path}: {kept}"
        );
    }
}

#[test]
fn a_record_that_is_not_whole_keeps_nothing_and_changes_no_result() {
    for (text, why) in [
        ("{", "is broken"),
        (
            r#"{"v":1,"why":"the recorder failed: x","shared":{},"tests":{}}"#,
            "failed: x",
        ),
        (
            r#"{"v":1,"why":null,"shared":{"always":["it starts `sh`"]},"tests":{}}"#,
            "it starts `sh`",
        ),
    ] {
        let two = Two::new(VITEST);
        two.records(text);
        let (_, kept, doc) = two.run(&[]);
        assert_eq!(
            (&doc["exit_code"], &doc["cases"]["passed"]),
            (&0.into(), &2.into()),
            "{doc:#}"
        );
        assert!(kept["why"].as_str().unwrap().contains(why), "{kept}");
        two.edit("one", "changed");
        assert!(two.run(&[]).0.is_empty(), "{text}");
    }
}

#[test]
fn only_a_tested_version_is_recorded_and_the_report_says_so() {
    let two = Two::new(VITEST);
    let package = r#"{"version":"5.1.99","bin":"./vitest.mjs"}"#;
    two.edit("node_modules/vitest/package.json", package);
    let (_, kept, doc) = two.run(&[]);
    assert_eq!(doc["exit_code"], 0, "{doc:#}");
    assert!(
        kept["why"]
            .as_str()
            .unwrap()
            .ends_with("the project has 5.1.99"),
        "{kept}"
    );
    assert!(!two.0.told("args").contains("--require"));
}

#[test]
fn a_setting_a_flag_and_a_filter_turn_it_off() {
    let two = Two::new(VITEST);
    two.run(&[]);
    two.edit("one", "changed");
    for args in [&["--no-cache"][..], &["--case", "a.test.ts works"]] {
        let (left_out, kept, doc) = two.run(args);
        assert!(left_out.is_empty() && kept.is_null(), "{args:?}: {doc:#}");
        assert!(!two.0.told("args").contains("--require"), "{args:?}");
    }
    let config = two.0.sample.dir.path().join("fastgate.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    two.edit(
        "fastgate.toml",
        &text.replace("reuse = 'opened'", "reuse = 'whole'"),
    );
    let (_, kept, doc) = two.run(&[]);
    assert!(kept.is_null(), "{doc:#}");
    assert!(!two.0.told("args").contains("--require"));
}

/// The mark that the variable names makes a test build check every result it would reuse.
#[test]
fn a_kept_result_that_a_check_finds_wrong_is_told_and_every_pass_goes() {
    let two = Two::new(VITEST);
    let mark = two.0.bin.path().join("draw");
    let run = |two: &Two| {
        let _ = std::fs::remove_file(two.0.bin.path().join("plan"));
        let env = [LIGHT_JOBS, ("FG_TEST_DRAW_SAMPLES", mark.to_str().unwrap())];
        two.0.sample.json_env(&["run", "web"], &env).0
    };
    run(&two);
    std::fs::write(&mark, "").unwrap();
    two.edit("three", "");
    let doc = run(&two);
    assert_eq!(doc["targets"][0]["kept_files"]["files"], 0, "{doc:#}");
    assert_eq!(doc["exit_code"], 0, "{doc:#}");

    two.edit("three", "changed");
    two.gives(&["a", "b"], "failed", &json!({}));
    let doc = run(&two);
    says(
        &doc,
        "FG6037",
        "`a.test.ts` of `web` ran fresh to check its result",
    );
    std::fs::remove_file(&mark).unwrap();
    two.gives(&["a", "b"], "passed", &json!({}));
    let doc = run(&two);
    assert_eq!(doc["targets"][0]["kept_files"]["files"], 0, "{doc:#}");
}

/// Recording is a trial that a project turns on, so by default no tool loads the recorder and no
/// test file keeps its result.
#[test]
fn by_default_nothing_is_recorded_and_every_test_file_runs() {
    for runner in [VITEST, "runner = 'jest'"] {
        let two = Two::with(runner);
        two.run(&[]);
        assert!(!two.0.told("args").contains("--require"), "{runner}");
        two.edit("one", "changed");
        let (left_out, kept, doc) = two.run(&[]);
        assert!(left_out.is_empty() && kept.is_null(), "{runner}: {doc:#}");
        assert!(!two.0.told("args").contains("--require"), "{runner}");
        assert!(
            no_record(two.0.sample.home.path()),
            "{runner}: a record was written"
        );
    }
}

/// Whether no record of opened files lies anywhere below `home`.
fn no_record(home: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(home) else {
        return true;
    };
    entries.flatten().all(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return no_record(&path);
        }
        // A record of opened files is the only stored file that holds both of these keys.
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
        !(text.contains("\"things\":") && text.contains("\"groups\":"))
    })
}
