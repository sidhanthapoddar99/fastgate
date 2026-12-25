//! `fastgate config` and `fastgate check`, run as the built binary against projects on disk.

use crate::common;
use crate::common::write;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

const TARGET: &str = "[boundary.fixture]\npaths = ['fastgate.toml']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n";

const MAIN: &str = ".fastgate/fastgate.yaml";
const API: &str = ".fastgate/boundaries/api.yaml";
/// The check `api.words`.
const WORDS: &str = "\
paths: [api/**]
custom:
  words: { type: test, run: ['true'], reads: [] }
";

/// A project folder and a home folder, so no real global config or variable leaks in.
struct Project {
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let p = Self {
            dir: tempfile::tempdir().expect("temp"),
            home: tempfile::tempdir().expect("temp"),
        };
        for (name, text) in files {
            crate::common::write(p.dir.path(), name, text);
        }
        // A project is a checkout, because check measures the rules against the files git tracks.
        p.git(&["init", "-q"]);
        p.git(&["add", "-A"]);
        p
    }

    /// A project with the one check `api.words`. A file in `more` stands in the place of its own.
    fn of_words(more: &[(&str, &str)]) -> Self {
        let own = [(MAIN, ""), (API, WORDS), ("api/code", "1")];
        Self::new(&[&own[..], more].concat())
    }

    fn git(&self, args: &[&str]) {
        common::git(self.dir.path(), args);
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        common::fastgate(self.dir.path(), self.home.path(), args, env)
    }

    fn json(&self, args: &[&str], env: &[(&str, &str)]) -> (Value, Output) {
        let out = self.run(args, env);
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (doc, out)
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_dangling_name_exits_2_as_the_config_topic_says() {
    let p = Project::of_words(&[(API, &format!("{WORDS}uses: [nothing]\n"))]);
    let out = p.run(&["check"], &[]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("no boundary is called `nothing`"), "{err}");
    assert!(err.contains(&format!("{API}:4:")), "{err}");
    let topic = p.run(&["help", "config-files"], &[]);
    let topic = String::from_utf8_lossy(&topic.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(topic.contains("a name that refers to nothing"), "{topic}");
    assert!(
        topic.contains("nothing stop every command that reads the config with exit 2"),
        "{topic}"
    );
}

#[test]
fn check_exits_0_on_a_clean_config_and_2_on_errors() {
    let p = Project::of_words(&[]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.starts_with("config read: 1 boundary, 1 check, from "),
        "{said}"
    );

    let misspelt = "paths: [api/**]\ncustom:\n  words:\n    type: test\n    run: ['true']\n    \
                    reeds: []\n";
    let bad = Project::of_words(&[(API, misspelt)]);
    let out = bad.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(err.contains("error[FG2010]: unknown key `"), "{err}");
    assert!(err.contains(&format!("  --> {API}:6:")), "{err}");
    assert!(err.contains("did you mean `reads`?"), "{err}");

    let (doc, out) = bad.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "FG2010");
    assert_eq!(doc["diagnostics"][0]["location"]["line"], 6);
}

#[test]
fn a_long_list_of_session_variables_is_cut() {
    let p = Project::of_words(&[]);
    let names: Vec<_> = (0..9).map(|n| format!("CLAUDE_CODE_X{n}")).collect();
    let env: Vec<_> = names.iter().map(|name| (name.as_str(), "1")).collect();
    let out = p.run(&["check"], &env);
    let text = String::from_utf8_lossy(&out.stdout);
    let hint = text.lines().find(|line| line.contains("session variables"));
    let hint = hint.unwrap_or_else(|| panic!("{text}"));
    let (_, names) = hint.split_once(" (").expect("the names");
    assert_eq!(names.matches(", ").count(), 4, "{hint}");
    assert!(names.contains(" more)"), "{hint}");
}

#[test]
fn an_unknown_target_is_answered_with_the_ones_there_are() {
    let p = Project::of_words(&[]);
    let out = p.run(&["run", "something-else"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("the checks are: api.words"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn check_with_no_project_file_exits_2() {
    let p = Project::new(&[]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("FG2043"));
}

#[test]
fn check_reports_warnings_and_still_passes() {
    let p = Project::of_words(&[("outside/extra.rs", "")]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("warning[FG2046]"), "{}", stderr(&out));
}

#[test]
fn check_lists_skipped_input_boundaries_and_names_the_keys_that_do_nothing() {
    let target = TARGET.replace("['fastgate.toml']", "['fastgate.toml', 'app/**/*.rs']");
    let p = Project::new(&[
        (
            "fastgate.toml",
            &format!(
                "[cache]\ndefault-excludes = false\n{target}cache-inputs = 'declared'\n\
                 git-ignore = false\n"
            ),
        ),
        (
            ".gitignore",
            "/app/generated/\n/app/fixtures/\n/app/node_modules/\n/unrelated/\n",
        ),
        ("app/generated/stale.rs", "ignored"),
        (".fastignore", "!/app/fixtures/\n"),
        ("app/fixtures/download.rs", "included"),
        ("app/node_modules/native.rs", "managed"),
        ("unrelated/stale.rs", "outside the owner glob"),
    ]);
    p.git(&["commit", "-qm", "declare ignored and restored folders"]);
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let hints: Vec<_> = doc["hints"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|hint| hint.starts_with("declared input globs"))
        .collect();
    assert_eq!(hints.len(), 1, "{doc}");
    let hint = hints[0];
    assert!(
        hint.starts_with("declared input globs skip Git-ignored \"app/generated/\""),
        "{hint}"
    );
    assert!(hint.contains("`/app/generated` to `.fastignore`"), "{hint}");
    assert!(hint.contains("`!/app/generated`"), "{hint}");
    let notes = doc["diagnostics"].as_array().unwrap().iter();
    let without_effect = notes.filter(|note| note["code"] == "FG2032");
    let causes: Vec<_> = without_effect.map(|note| &note["cause"]).collect();
    let keys = ["cache.default-excludes", "target.t.git-ignore"];
    let keys = keys.map(|key| format!("`{key}` does nothing any more"));
    assert_eq!(causes, keys.each_ref(), "{doc}");
}

#[test]
fn config_show_names_the_source_of_every_value_in_every_layer() {
    let local = ".fastgate/local/fastgate.yaml";
    let p = Project::of_words(&[
        (MAIN, "id: shown\nchecks:\n  case-limit: 2s\n"),
        (local, "checks:\n  fail-fast: false\n"),
    ]);
    write(p.home.path(), "fastgate.yaml", "show-insights: false\n");
    let home = p.home.path().to_string_lossy().into_owned();
    let env = [
        ("FASTGATE_HOME", home.as_str()),
        ("FASTGATE_CASE_LIMIT", "4s"),
    ];
    let (doc, out) = p.json(&["config", "show", "--json", "--case-limit", "5s"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(doc["schema_version"], 1);
    let values = doc["values"].as_array().expect("values");
    let by_key = |k: &str| {
        let row = values.iter().find(|v| v["key"] == k);
        row.unwrap_or_else(|| panic!("no {k}: {doc}"))
    };
    let limit = by_key("checks.case-limit");
    assert_eq!(limit["value"], "5s");
    assert_eq!(limit["source"]["kind"], "flag");
    let below = &limit["overrides"];
    assert_eq!(below[0]["source"]["var"], "FASTGATE_CASE_LIMIT");
    assert_eq!(below[1]["source"]["line"], 3);
    let insights = by_key("show-insights")["source"]["file"].as_str();
    assert_eq!(
        Path::new(insights.expect("file")),
        p.home.path().join("fastgate.yaml")
    );
    assert_eq!(by_key("checks.fail-fast")["source"]["file"], local);
    for v in values {
        assert_ne!(v["source"]["kind"], "default", "{v}");
    }
    let files = doc["files"].as_array().expect("files").iter();
    let layers: Vec<_> = files.map(|f| f["layer"].clone()).collect();
    assert_eq!(layers, ["global", "project", "project", "local"]);
}

#[test]
fn config_explain_prints_the_key_and_fails_on_an_unknown_one() {
    let p = Project::new(&[]);
    let (doc, out) = p.json(&["config", "explain", "checks.case-limit", "--json"], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(doc["default"], "30s");
    assert_eq!(doc["env"], "FASTGATE_CASE_LIMIT");
    let out = p.run(&["config", "explain", "checks.case-limt"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("FG2030"));
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_utf8_is_an_error_only_when_fastgate_reads_it() {
    use std::os::unix::ffi::OsStrExt;
    let p = Project::of_words(&[]);
    let bad = std::ffi::OsStr::from_bytes(b"\xff");
    let run = |name: &str| {
        Command::new(env!("CARGO_BIN_EXE_fastgate"))
            .args(["config", "show"])
            .current_dir(p.dir.path())
            .env_clear()
            .env("HOME", p.home.path())
            .env(name, bad)
            .output()
            .expect("the binary runs")
    };
    let out = run("SOME_OTHER_VAR");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = run("FASTGATE_CASE_LIMIT");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("FASTGATE_CASE_LIMIT"), "{err}");
}

#[test]
fn an_unknown_fastgate_variable_is_a_warning() {
    let p = Project::of_words(&[]);
    let out = p.run(&["config", "show"], &[("FASTGATE_CASE_LIMTI", "7s")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("warning[FG2023]"), "{}", stderr(&out));
    let out = p.run(&["config", "show"], &[("FASTGATE_TMPFS_DIR", "/dev/shm")]);
    assert!(!stderr(&out).contains("FG2023"), "{}", stderr(&out));
}

/// The live view gives it to the fastgate that it starts in its stead.
#[test]
fn the_variable_that_says_where_a_person_was_in_the_view_is_no_unknown_one() {
    let p = Project::of_words(&[]);
    let out = p.run(&["config", "show"], &[("FASTGATE_VIEW", "page=Runs\n")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!stderr(&out).contains("FG2023"), "{}", stderr(&out));
}

#[test]
fn the_config_flag_wins_over_its_variable() {
    let other = "other/.fastgate/fastgate.yaml";
    let p = Project::of_words(&[(other, ""), ("other/.fastgate/boundaries/shop.yaml", WORDS)]);
    let env = [("FASTGATE_CONFIG", other)];
    let by_var = p.run(&["--json", "config", "show"], &env);
    let text = String::from_utf8_lossy(&by_var.stdout);
    assert!(text.contains("shop.words.run"), "{text}");
    let by_flag = p.run(&["--json", "config", "show", "--config", MAIN], &env);
    let text = String::from_utf8_lossy(&by_flag.stdout);
    assert!(
        text.contains("api.words.") && !text.contains("shop.words."),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_path_json_cannot_hold_is_an_error_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let p = Project::new(&[]);
    let dir = p.dir.path().join(std::ffi::OsStr::from_bytes(b"bad\xff"));
    std::fs::create_dir(&dir).expect("mkdir");
    fastgate_workspace::config::test_project::write(&dir, &[("boundaries/api.yaml", WORDS)]);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fastgate"))
            .args(args)
            .current_dir(&dir)
            .env_clear()
            .env("HOME", p.home.path())
            .output()
            .expect("the binary runs")
    };
    // Text shows the path with the bad bytes replaced; JSON cannot hold it, so it fails.
    let text = run(&["config", "show"]);
    assert_eq!(text.status.code(), Some(0), "{}", stderr(&text));
    let json = run(&["--json", "config", "show"]);
    assert_eq!(json.status.code(), Some(3), "{}", stderr(&json));
    let doc: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON");
    assert_eq!(
        doc["diagnostics"][0]["exit_class"], "could-not-run",
        "{doc}"
    );
    assert!(doc.get("root").is_none());
}

/// The check `api.words` with this environment.
fn words_with_env(env: &str) -> String {
    format!(
        "paths: [api/**]\ncustom:\n  words:\n    type: test\n    run: ['true']\n    env:\n{env}"
    )
}

#[test]
fn config_show_hides_secret_env_values_and_url_passwords_but_keeps_their_keys() {
    let own = words_with_env(
        "      API_TOKEN: tok-very-secret\n      PROD_TOKEN: low-secret-1\n      JOBS: '4'\n      \
         DB: \"postgres://app:pw-hidden-1@db/x connect to 'https://other:pw'hidden-2@other.invalid/x'\"\n",
    );
    // A later layer overrides one secret, so both its values must stay hidden.
    let local = "custom:\n  words:\n    env:\n      PROD_TOKEN: high-secret-2\n";
    let s = common::Sample::with_config(&[
        ("boundaries/api.yaml", &own),
        ("local/boundaries/api.yaml", local),
    ]);
    for args in [
        vec!["config", "show"],
        vec!["config", "show", "--json"],
        vec!["config", "show", "--effective"],
    ] {
        let out = s.run(&args);
        let all = format!("{}{}", common::stdout(&out), common::stderr(&out));
        assert_eq!(out.status.code(), Some(0), "{args:?}: {all}");
        for secret in [
            "tok-very-secret",
            "pw-hidden-1",
            "pw'hidden-2",
            "low-secret-1",
            "high-secret-2",
        ] {
            assert!(!all.contains(secret), "{args:?} shows {secret}: {all}");
        }
        for kept in [
            "API_TOKEN",
            "PROD_TOKEN",
            "postgres://app:[redacted]@db/x",
            "https://other:[redacted]@other.invalid/x",
        ] {
            assert!(all.contains(kept), "{args:?} lost {kept}: {all}");
        }
    }
}

#[test]
fn show_reports_the_checkout_local_source() {
    let local = ".fastgate/local/fastgate.yaml";
    let p = Project::of_words(&[(local, "checks:\n  case-limit: 4s\n")]);
    let (show, out) = p.json(&["config", "show", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{show:#}");
    let mut files = show["files"].as_array().expect("files").iter();
    assert!(
        files.any(|row| {
            row["layer"] == "local" && row["file"].as_str().unwrap().ends_with(local)
        }),
        "{show:#}"
    );
}

#[test]
fn config_dir_is_global_and_show_reports_its_folder_and_source() {
    let p = Project::of_words(&[("machine/fastgate.yaml", "checks:\n  case-limit: 4s\n")]);
    let (doc, out) = p.json(&["--config-dir=machine", "config", "show", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{doc:#}");
    assert_eq!(doc["machine_folder"]["source"]["flag"], "--config-dir");
    assert!(
        doc["machine_folder"]["path"]
            .as_str()
            .unwrap()
            .ends_with("/machine")
    );
}

#[test]
fn the_status_document_masks_the_config_as_config_show_does() {
    let own = words_with_env(
        "      API_TOKEN: tok-very-secret\n      DB: postgres://app:pw-hidden-1@db/x\n      \
         AUTHORIZATION: Bearer hdr-hidden-2\n",
    );
    let s = common::Sample::with_config(&[("boundaries/api.yaml", &own)]);
    let out = s.run(&["status", "--machine", "--json"]);
    let all = format!("{}{}", common::stdout(&out), common::stderr(&out));
    assert_eq!(common::code(&out), 0, "{all}");
    assert!(
        !all.contains("tok-very-secret")
            && !all.contains("pw-hidden-1")
            && !all.contains("hdr-hidden-2"),
        "{all}"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let rows = doc["status"]["config"]["rows"]
        .as_array()
        .expect("config rows");
    let value = |key: &str| {
        rows.iter()
            .find(|r| r["key"] == key)
            .map(|r| r["value"].clone())
            .unwrap_or_else(|| panic!("no row {key}: {rows:?}"))
    };
    assert_eq!(value("api.words.env.API_TOKEN"), "[redacted]");
    assert_eq!(value("api.words.env.DB"), "postgres://app:[redacted]@db/x");
    // `AUTHORIZATION` joined the secret words when the two lists became one.
    assert_eq!(value("api.words.env.AUTHORIZATION"), "[redacted]");
}

#[cfg(feature = "schema")]
#[test]
fn rust_profile_fields_report_their_own_values_and_sources() {
    let rust = ".fastgate/languages/rust.yaml";
    let local = ".fastgate/local/languages/rust.yaml";
    let project = Project::of_words(&[
        (rust, "profile:\n  opt-level: 1\n  debug: limited\n"),
        (local, "profile:\n  opt-level: z\n"),
    ]);
    let (show, output) = project.json(&["config", "show", "--effective", "--json"], &[]);
    assert!(output.status.success(), "{show}");
    let rows = show["values"].as_array().expect("config values");
    for (field, value, file, overrides) in
        [("opt-level", "z", local, 1), ("debug", "limited", rust, 0)]
    {
        let key = format!("languages.rust.profile.{field}");
        let row = rows.iter().find(|row| row["key"] == key);
        let row = row.unwrap_or_else(|| panic!("no {key}: {show}"));
        assert_eq!(row["value"], value);
        assert_eq!(row["source"]["file"], file, "{row}");
        assert_eq!(row["overrides"].as_array().unwrap().len(), overrides);
    }
}

#[cfg(feature = "schema")]
#[test]
fn explain_shows_the_built_in_debug_level_and_the_projects_own() {
    let key = "languages.rust.profile.debug";
    let project = Project::of_words(&[]);
    let (doc, out) = project.json(&["config", "explain", key, "--json"], &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["default"], 0, "{doc}");
    let rust = ".fastgate/languages/rust.yaml";
    let project = Project::of_words(&[(rust, "profile: { debug: project }\n")]);
    let (doc, out) = project.json(&["config", "explain", key, "--json"], &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["value"], "project", "{doc}");
}

#[test]
fn min_version_stops_the_cli_with_fg2035_before_other_errors() {
    let main = "min-version: 99.0.0\nfuture: { unknown: true }\n";
    let project = Project::of_words(&[(MAIN, main)]);
    let (doc, out) = project.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(2), "{doc}");
    let diags = doc["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diags.len(), 1, "{doc}");
    assert_eq!(diags[0]["code"], "FG2035");
}

/// A run has a coordinator and workers, and each reads the home.
#[test]
fn a_warning_about_the_home_appears_once_in_a_run() {
    let project = Project::of_words(&[]);
    let home = project.home.path().join(".fastgate");
    write(&home, "fastgate.yaml", "future-key: true\n");
    let env = [("FASTGATE_GUARD", "off")];
    let (doc, out) = project.json(&["run", "--json", "api.words"], &env);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let told = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let told = told.filter(|d| d["cause"].as_str().unwrap().contains("future-key"));
    assert_eq!(told.count(), 1, "{doc}");

    let checked = project.run(&["check"], &env);
    let err = stderr(&checked);
    assert_eq!(checked.status.code(), Some(0), "{err}");
    assert_eq!(err.matches("unknown key `future-key`").count(), 1, "{err}");
}

/// The checks `api.fast` and `api.slow`.
fn fast_and_slow() -> Project {
    let checks = "paths: [api/**]\ncustom:\n  \
                  fast: { type: test, run: ['true'], reads: [] }\n  \
                  slow: { type: test, run: [sleep, '0.5'], reads: [] }\n";
    Project::of_words(&[(API, checks)])
}

#[test]
fn set_overrides_reach_config_show_explain_and_plan() {
    let project = fast_and_slow();
    let env = [("FASTGATE_GUARD", "off")];
    let (show_doc, show_out) = project.json(
        &[
            "config",
            "show",
            "--json",
            "--set",
            "checks.case-limit=12s",
            "--set",
            "api.slow.case-limit=100ms",
        ],
        &env,
    );
    assert_eq!(show_out.status.code(), Some(0), "{show_doc}");
    assert!(
        show_doc["values"]
            .as_array()
            .expect("values")
            .iter()
            .any(|row| row["key"] == "api.slow.case-limit" && row["value"] == "100ms"),
        "{show_doc}"
    );

    #[cfg(feature = "schema")]
    {
        let (exp_doc, exp_out) = project.json(
            &[
                "config",
                "explain",
                "api.slow",
                "case-limit",
                "--json",
                "--set",
                "api.slow.case-limit=100ms",
            ],
            &env,
        );
        assert_eq!(exp_out.status.code(), Some(0), "{exp_doc}");
        assert_eq!(exp_doc["value"], "100ms");
    }

    let (plan_doc, plan_out) =
        project.json(&["plan", "--json", "--set", "checks.fail-fast=false"], &env);
    assert_eq!(plan_out.status.code(), Some(0), "{plan_doc}");

    let (bad_doc, bad_out) =
        project.json(&["config", "show", "--json", "--set", "ram.budget=0"], &env);
    assert_eq!(bad_out.status.code(), Some(2), "{bad_doc}");
    assert_eq!(bad_doc["diagnostics"][0]["code"], "FG2038");
}

/// The coordinator and its workers must see the same value, so `api.slow` runs out of its 100 ms.
#[test]
fn a_set_override_reaches_a_runs_workers_and_its_report() {
    let project = fast_and_slow();
    let env = [("FASTGATE_GUARD", "off")];
    let (run_doc, run_out) = project.json(
        &[
            "run",
            "--json",
            "--no-fail-fast",
            "--set",
            "api.slow.case-limit=100ms",
            "api.fast",
            "api.slow",
        ],
        &env,
    );
    let unjudged =
        crate::common::assert_timeout(&run_doc, crate::common::code(&run_out), "api.slow");
    assert_eq!(
        run_doc["set"],
        serde_json::json!(["api.slow.case-limit=100ms"])
    );
    let targets = run_doc["targets"].as_array().expect("targets");
    let b = targets
        .iter()
        .find(|t| t["name"] == "api.slow")
        .expect("the row of the slow check");
    assert_eq!(
        b["status"],
        if unjudged { "not_run" } else { "failed" },
        "{b}"
    );
    assert_eq!(b["settings"]["schema"], 2, "{b}");
    assert_eq!(b["settings"]["run"]["budget_ms"], 100, "{b}");
    assert_eq!(
        b["settings"]["sources"]["budget"]["source"], "flag --set api.slow.case-limit=100ms",
        "{b}"
    );
    assert_eq!(run_doc["failures"][0]["why"], "timed_out", "{run_doc}");
}

mod layout;
mod migrated;
mod numbers;
mod reserve;
mod share;
mod steps;
#[cfg(feature = "schema")]
mod tables;
mod versions;
#[cfg(feature = "schema")]
mod words;

#[test]
fn protected_ignored_glob_hints_do_not_repeat_secret_names() {
    let p = Project::new(&[
        (
            "fastgate.toml",
            &format!(
                "{}cache-inputs = 'declared'\n",
                TARGET.replace("['fastgate.toml']", "['fastgate.toml', 'app/**/*.rs']")
            ),
        ),
        (".gitignore", "/app/*/\n"),
        ("app/private-hint-12/input.rs", "ignored"),
        ("app/generated/input.rs", "visible"),
    ]);
    let (doc, out) = p.json(&["check", "--json"], &[("GITHUB_TOKEN", "private-hint-12")]);
    assert!(out.status.success());
    assert!(doc["hints"].to_string().contains("generated"));
    assert!(!doc.to_string().contains("private-hint-12"));
}

mod resources;
