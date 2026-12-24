//! `fastgate config` and `fastgate check`, run as the built binary against projects on disk.

use crate::common;
use crate::common::write;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

const TARGET: &str = "[boundary.fixture]\npaths = ['fastgate.toml']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n";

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
    let p = Project::new(&[(
        "fastgate.toml",
        &format!("{TARGET}reaches = [\"nothing\"]\n"),
    )]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("error[FG4002]"), "{}", stderr(&out));
    let topic = p.run(&["help", "config-files"], &[]);
    let topic = String::from_utf8_lossy(&topic.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(topic.contains("a name that refers to nothing"), "{topic}");
    assert!(topic.contains("fail with exit 2"), "{topic}");
}

#[test]
fn check_exits_0_on_a_clean_config_and_2_on_errors() {
    let p = Project::new(&[(
        "fastgate.toml",
        &format!("[[rule]]\npaths = [\"**\"]\nowner = \"t\"\n{TARGET}"),
    )]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("config read: 1 targets"));

    let bad = Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\nboundry = []\n",
    )]);
    let out = bad.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(
        err.contains("error[FG2010]: unknown key `target.t.boundry`"),
        "{err}"
    );
    assert!(
        err.contains("  --> .fastgate/boundaries/fixture.toml:5:1 (target.t.boundry)"),
        "{err}"
    );
    assert!(err.contains("did you mean `boundary`?"), "{err}");

    let (doc, out) = bad.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "FG2010");
    assert_eq!(doc["diagnostics"][0]["location"]["line"], 5);
}

#[test]
fn a_long_list_of_session_variables_is_cut() {
    let p = Project::new(&[("fastgate.toml", TARGET)]);
    let names: Vec<_> = (0..9).map(|n| format!("CLAUDE_CODE_X{n}")).collect();
    let env: Vec<_> = names.iter().map(|name| (name.as_str(), "1")).collect();
    let out = p.run(&["check"], &env);
    let text = String::from_utf8_lossy(&out.stdout);
    let hint = text.lines().find(|line| line.contains("session variables"));
    let hint = hint.unwrap_or_else(|| panic!("{text}"));
    assert_eq!(hint.matches(", ").count(), 4, "{hint}");
    assert!(hint.contains(" more)"), "{hint}");
}

#[test]
fn an_unknown_target_is_answered_with_the_ones_there_are() {
    let p = Project::new(&[("fastgate.toml", TARGET)]);
    let out = p.run(&["run", "something-else"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("the targets are: t"),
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
    let p = Project::new(&[(
        "fastgate.toml",
        &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
    )]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("warning[FG2021]"), "{}", stderr(&out));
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
    let p = Project::new(&[
        (
            "fastgate.toml",
            &format!("[defaults]\nbudget = \"2s\"\n{TARGET}"),
        ),
        (
            "fastgate.extra.json",
            "{\"target\": {\"t\": {\"description\": \"x\"}}}",
        ),
    ]);
    std::fs::write(
        p.home.path().join("fastgate.toml"),
        "[defaults]\ntier = \"heavy\"\n",
    )
    .expect("write");
    let home = p.home.path().to_string_lossy().into_owned();
    let env = [("FASTGATE_HOME", home.as_str()), ("FASTGATE_BUDGET", "4s")];
    let (doc, out) = p.json(&["config", "show", "--json", "--budget", "5s"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(doc["schema_version"], 1);
    let values = doc["values"].as_array().expect("values");
    let by_key = |k: &str| {
        values
            .iter()
            .find(|v| v["key"] == k)
            .unwrap_or_else(|| panic!("no {k}"))
    };
    let budget = by_key("test.budget");
    assert_eq!(budget["value"], "5s");
    assert_eq!(budget["source"]["kind"], "flag");
    assert_eq!(budget["overrides"][0]["source"]["var"], "FASTGATE_BUDGET");
    assert_eq!(budget["overrides"][1]["source"]["line"], 2);
    let tier = by_key("general.tier");
    assert_eq!(
        Path::new(tier["source"]["file"].as_str().expect("file")),
        p.home.path().join("fastgate.toml")
    );
    assert_eq!(
        by_key("target.t.description")["source"]["file"],
        "fastgate.extra.json"
    );
    for v in values {
        assert_ne!(v["source"]["kind"], "default", "{v}");
    }
    let layers: Vec<_> = doc["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|f| f["layer"].clone())
        .collect();
    assert_eq!(layers, ["global", "project", "include", "extra"]);
}

#[test]
fn config_explain_prints_the_key_and_fails_on_an_unknown_one() {
    let p = Project::new(&[]);
    let (doc, out) = p.json(&["config", "explain", "defaults.budget", "--json"], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(doc["default"], "30s");
    assert_eq!(doc["env"], "FASTGATE_BUDGET");
    let out = p.run(&["config", "explain", "target.x.boundry"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("FG2030"));
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_utf8_is_an_error_only_when_fastgate_reads_it() {
    use std::os::unix::ffi::OsStrExt;
    let p = Project::new(&[("fastgate.toml", TARGET)]);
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
    let out = run("FASTGATE_TIER");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("FASTGATE_TIER"), "{}", stderr(&out));
}

#[test]
fn an_unknown_fastgate_variable_is_a_warning() {
    let p = Project::new(&[("fastgate.toml", TARGET)]);
    let out = p.run(&["config", "show"], &[("FASTGATE_TEIR", "heavy")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("warning[FG2023]"), "{}", stderr(&out));
    let out = p.run(&["config", "show"], &[("FASTGATE_TMPFS_DIR", "/dev/shm")]);
    assert!(!stderr(&out).contains("FG2023"), "{}", stderr(&out));
}

/// The live view gives it to the fastgate that it starts in its stead.
#[test]
fn the_variable_that_says_where_a_person_was_in_the_view_is_no_unknown_one() {
    let p = Project::new(&[("fastgate.toml", TARGET)]);
    let out = p.run(&["config", "show"], &[("FASTGATE_VIEW", "page=Runs\n")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!stderr(&out).contains("FG2023"), "{}", stderr(&out));
}

#[test]
fn the_config_flag_wins_over_its_variable() {
    let p = Project::new(&[
        ("fastgate.toml", TARGET),
        (
            "other/fastgate.toml",
            "[defaults]\ntier = \"heavy\"\n[boundary.fixture]\npaths = ['**']\n[target.o]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n",
        ),
    ]);
    let env = [("FASTGATE_CONFIG", "other/fastgate.toml")];
    let by_var = p.run(&["--json", "config", "show"], &env);
    assert!(String::from_utf8_lossy(&by_var.stdout).contains("target.o.runner"));
    let by_flag = p.run(
        &["--json", "config", "show", "--config", "fastgate.toml"],
        &env,
    );
    let text = String::from_utf8_lossy(&by_flag.stdout);
    assert!(
        text.contains("target.t.") && !text.contains("target.o."),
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
    crate::common::write_test_project(dir.join("fastgate.toml"), TARGET).expect("write");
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

#[test]
fn config_show_hides_secret_env_values_and_url_passwords_but_keeps_their_keys() {
    let s = common::Sample::new();
    let text = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\
                env = { API_TOKEN = \"tok-very-secret\", \"API_TOKEN.prod\" = \"low-secret-1\", DB = \"postgres://app:pw-hidden-1@db/x connect to 'https://other:pw'hidden-2@other.invalid/x'\", JOBS = \"4\" }\n";
    common::write_project(s.dir.path().join("fastgate.toml"), text).expect("write");
    // A later layer overrides one secret, so both its values must stay hidden.
    std::fs::write(
        s.dir.path().join("fastgate.extra.json"),
        r#"{"target": {"t": {"env": {"API_TOKEN.prod": "high-secret-2"}}}}"#,
    )
    .expect("write");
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
            "API_TOKEN.prod",
            "postgres://app:[redacted]@db/x",
            "https://other:[redacted]@other.invalid/x",
        ] {
            assert!(all.contains(kept), "{args:?} lost {kept}: {all}");
        }
        assert!(
            all.replace("API_TOKEN.prod", "").contains("API_TOKEN"),
            "{args:?} lost the plain key: {all}"
        );
    }
}

#[test]
fn show_and_explain_report_the_checkout_local_source() {
    let p = Project::new(&[
        ("fastgate.toml", TARGET),
        ("fastgate.local.toml", "[defaults]\nbudget = \"4s\"\n"),
    ]);
    let (show, out) = p.json(&["config", "show", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{show:#}");
    assert!(show["files"].as_array().expect("files").iter().any(|row| {
        row["layer"] == "local"
            && row["file"]
                .as_str()
                .unwrap()
                .ends_with("fastgate.local.toml")
    }));
    let (explain, out) = p.json(&["config", "explain", "defaults.budget", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{explain:#}");
    assert_eq!(explain["source"]["file"], "fastgate.local.toml");
    assert_eq!(explain["source"]["line"], 2);
}

#[test]
fn config_dir_is_global_and_show_reports_its_folder_and_source() {
    let p = Project::new(&[
        ("fastgate.toml", TARGET),
        ("machine/fastgate.toml", "[defaults]\nbudget = \"4s\"\n"),
    ]);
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
fn the_local_file_loads_an_absolute_machine_path_and_home_prefixed_includes() {
    let p = Project::new(&[(
        "fastgate.toml",
        &format!("[project]\ninclude = [\"~/part.toml\"]\n{TARGET}"),
    )]);
    write(p.home.path(), "part.toml", "[defaults]\nbudget = \"8s\"\n");
    let settings = p.home.path().join("machine");
    std::fs::create_dir(&settings).expect("machine folder");
    write(&settings, "fastgate.toml", "[defaults]\nbudget = \"15s\"\n");
    let config = format!("config-dir = {:?}\n", settings.to_str().unwrap());
    write(p.dir.path(), "fastgate.local.toml", &config);
    let (doc, out) = p.json(&["config", "show", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{doc:#}");
    let values = doc["values"].as_array().expect("effective values");
    let budget = values
        .iter()
        .find(|row| row["key"] == "test.budget")
        .expect("budget");
    assert_eq!(budget["value"], "8s");
    assert!(
        budget["source"]["file"]
            .as_str()
            .unwrap()
            .ends_with("/part.toml")
    );
}

#[test]
fn the_status_document_masks_the_config_as_config_show_does() {
    let s = common::Sample::new();
    let text = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\
                env = { API_TOKEN = \"tok-very-secret\", DB = \"postgres://app:pw-hidden-1@db/x\", \
                AUTHORIZATION = \"Bearer hdr-hidden-2\" }\n";
    common::write_project(s.dir.path().join("fastgate.toml"), text).expect("write");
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
    assert_eq!(value("target.t.env.API_TOKEN"), "[redacted]");
    assert_eq!(value("target.t.env.DB"), "postgres://app:[redacted]@db/x");
    // `AUTHORIZATION` joined the secret words when the two lists became one.
    assert_eq!(value("target.t.env.AUTHORIZATION"), "[redacted]");
}

#[cfg(feature = "schema")]
#[test]
fn rust_test_profile_fields_report_their_own_values_and_sources() {
    let project = Project::new(&[
        (
            "fastgate.toml",
            &format!("{TARGET}\n[rust.test-profile]\nopt-level = 1\ndebug = 'limited'\n"),
        ),
        (
            "fastgate.local.toml",
            "[rust.test-profile]\nopt-level = 'z'\n",
        ),
    ]);
    std::fs::write(
        project.home.path().join("fastgate.toml"),
        "[rust.test-profile]\nopt-level = 3\ndebug = true\nincremental = false\n",
    )
    .unwrap();
    let env = [("FASTGATE_HOME", project.home.path().to_str().unwrap())];
    let (show, output) = project.json(&["config", "show", "--effective", "--json"], &env);
    assert!(output.status.success(), "{show}");
    let fields = [
        (
            "opt-level",
            serde_json::json!("z"),
            "fastgate.local.toml",
            2,
        ),
        ("debug", serde_json::json!("limited"), "fastgate.toml", 1),
        ("incremental", serde_json::json!(false), "fastgate.toml", 0),
    ];
    for (field, value, file, overrides) in fields {
        let key = format!("rust.test.profile.{field}");
        let rows = show["values"].as_array().expect("config values");
        let row = rows
            .iter()
            .find(|row| row["key"] == key)
            .expect("profile row");
        assert_eq!(row["value"], value);
        assert!(
            row["source"]["file"].as_str().unwrap().ends_with(file),
            "{row}"
        );
        let (explain, output) = project.json(&["config", "explain", &key, "--json"], &env);
        assert!(output.status.success(), "{explain}");
        assert_eq!(explain["value"], row["value"]);
        assert_eq!(explain["source"], row["source"]);
        assert_eq!(explain["files"].as_array().unwrap().len(), 3);
        assert_eq!(row["overrides"].as_array().unwrap().len(), overrides);
    }
}

#[cfg(feature = "schema")]
#[test]
fn config_explain_for_target_reports_winner_and_losers() {
    let project = Project::new(&[
        (
            "fastgate.toml",
            "[rust.test]\nparallel = true\n[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
        ),
        ("fastgate.local.toml", "[test]\nparallel = false\n"),
    ]);
    let (doc, out) = project.json(
        &["config", "explain", "api", "rust.test.parallel", "--json"],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["applies"], true);
    assert_eq!(doc["target"], "api");
    assert_eq!(doc["value"], false);
    assert_eq!(doc["winner"]["table"], "[test] parallel");
    assert_eq!(doc["losers"][0]["table"], "[rust.test] parallel");
    assert_eq!(
        doc["losers"][0]["reason"],
        "a higher file wins, even through a wider table"
    );
    assert_eq!(doc["in_pass_key"], true);
    assert_eq!(doc["in_group_key"], false);

    let text = project.run(&["config", "explain", "api", "rust.test.parallel"], &[]);
    assert_eq!(text.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains("rust.test.parallel = false   for target api"),
        "{stdout}"
    );
    assert!(stdout.contains("[test] parallel"), "{stdout}");
    assert!(stdout.contains("[rust.test] parallel"), "{stdout}");
}

#[cfg(feature = "schema")]
#[test]
fn config_explain_for_target_reports_not_applicable_and_unknown_target() {
    let project = Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.web]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )]);
    let (na_doc, na_out) = project.json(
        &["config", "explain", "web", "rust.test.parallel", "--json"],
        &[],
    );
    assert_eq!(na_out.status.code(), Some(0), "{na_doc}");
    assert_eq!(na_doc["applies"], false);
    assert!(
        na_doc["not_applicable_reason"]
            .as_str()
            .is_some_and(|s| s.contains("command"))
    );

    let (bad_doc, bad_out) = project.json(
        &["config", "explain", "missing", "test.budget", "--json"],
        &[],
    );
    assert_eq!(bad_out.status.code(), Some(2), "{bad_doc}");
    assert_eq!(bad_doc["diagnostics"][0]["code"], "FG6029");
}

#[test]
fn min_version_stops_the_cli_with_fg2035_before_other_errors() {
    let project = Project::new(&[(
        "fastgate.toml",
        "[general]\nmin-version = \"99.0.0\"\n[future]\nunknown = true\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )]);
    let (doc, out) = project.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(2), "{doc}");
    let diags = doc["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diags.len(), 1, "{doc}");
    assert_eq!(diags[0]["code"], "FG2035");
}

#[test]
fn global_deprecation_warning_appears_once_in_a_run() {
    let project = Project::new(&[("fastgate.toml", TARGET)]);
    let fg_home = project.home.path().join(".fastgate");
    std::fs::create_dir_all(&fg_home).expect("mkdir .fastgate");
    write(&fg_home, "fastgate.toml", "[defaults]\nbudget = \"10s\"\n");
    let env = [("FASTGATE_GUARD", "off")];
    let (doc, out) = project.json(&["run", "--json", "t"], &env);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let count = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "FG2033")
        .count();
    assert_eq!(count, 1, "{doc}");

    let checked = project.run(&["check"], &env);
    assert_eq!(checked.status.code(), Some(0), "{}", stderr(&checked));
    assert_eq!(
        stderr(&checked).matches("warning[FG2033]").count(),
        1,
        "{}",
        stderr(&checked)
    );
}

fn fast_and_slow_target() -> Project {
    Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.a]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = false\n\
         [target.b]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"sleep\", \"0.5\"]\n",
    )])
}

#[test]
fn set_overrides_reach_config_show_explain_and_plan() {
    let project = fast_and_slow_target();
    let env = [("FASTGATE_GUARD", "off")];
    let (show_doc, show_out) = project.json(
        &[
            "config",
            "show",
            "--json",
            "--set",
            "test.budget=12s",
            "--set",
            "target.b.budget=100ms",
        ],
        &env,
    );
    assert_eq!(show_out.status.code(), Some(0), "{show_doc}");
    assert!(
        show_doc["values"]
            .as_array()
            .expect("values")
            .iter()
            .any(|row| row["key"] == "target.b.budget" && row["value"] == "100ms"),
        "{show_doc}"
    );

    #[cfg(feature = "schema")]
    {
        let (exp_doc, exp_out) = project.json(
            &[
                "config",
                "explain",
                "b",
                "budget",
                "--json",
                "--set",
                "target.b.budget=100ms",
            ],
            &env,
        );
        assert_eq!(exp_out.status.code(), Some(0), "{exp_doc}");
        assert_eq!(exp_doc["value"], "100ms");
        assert_eq!(exp_doc["in_pass_key"], true);
    }

    let (plan_doc, plan_out) =
        project.json(&["plan", "--json", "--set", "general.tier=heavy"], &env);
    assert_eq!(plan_out.status.code(), Some(0), "{plan_doc}");

    let (bad_doc, bad_out) =
        project.json(&["config", "show", "--json", "--set", "ram.budget=0"], &env);
    assert_eq!(bad_out.status.code(), Some(2), "{bad_doc}");
    assert_eq!(bad_doc["diagnostics"][0]["code"], "FG2038");
}

/// The coordinator and its workers must see the same value, so `b` runs out of its 100 ms.
#[test]
fn a_set_override_reaches_a_runs_workers_and_its_report() {
    let project = fast_and_slow_target();
    let env = [("FASTGATE_GUARD", "off")];
    let (run_doc, run_out) = project.json(
        &[
            "run",
            "--json",
            "--no-fail-fast",
            "--set",
            "target.b.budget=100ms",
            "a",
            "b",
        ],
        &env,
    );
    let unjudged = crate::common::assert_timeout(&run_doc, crate::common::code(&run_out), "b");
    assert_eq!(run_doc["set"], serde_json::json!(["target.b.budget=100ms"]));
    let targets = run_doc["targets"].as_array().expect("targets");
    let b = targets
        .iter()
        .find(|t| t["name"] == "b")
        .expect("target b row");
    assert_eq!(
        b["status"],
        if unjudged { "not_run" } else { "failed" },
        "{b}"
    );
    assert_eq!(b["settings"]["schema"], 2, "{b}");
    assert_eq!(b["settings"]["run"]["budget_ms"], 100, "{b}");
    assert_eq!(
        b["settings"]["sources"]["budget"]["source"], "flag --set target.b.budget=100ms",
        "{b}"
    );
    assert_eq!(run_doc["failures"][0]["why"], "timed_out", "{run_doc}");
}

const OLD_KEYS: &str = "# keep me\n[project]\nid = \"demo\"\n[defaults]\nbudget = \"15s\"\nfail_fast = false\n[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n";

/// A project that still has its whole config in `fastgate.toml`.
fn old_project() -> Project {
    let project = Project::new(&[]);
    std::fs::write(project.dir.path().join("fastgate.toml"), OLD_KEYS).expect("the old config");
    project
}

/// Runs `config migrate` with `flags` and returns its document, its exit code and the file after it.
fn migrate(project: &Project, flags: &[&str]) -> (serde_json::Value, Option<i32>, String) {
    let args = [&["config", "migrate", "--json"], flags].concat();
    let (doc, out) = project.json(&args, &[("FASTGATE_GUARD", "off")]);
    let file = project.dir.path().join("fastgate.toml");
    let text = std::fs::read_to_string(file).expect("config");
    (doc, out.status.code(), text)
}

#[test]
fn config_migrate_previews_one_ignore_file_and_keeps_the_source_until_apply() {
    let project = old_project();
    let root = project.dir.path();
    let main = format!(
        "{OLD_KEYS}\n[cache]\nexclude = ['logs']\ninclude-ignored = ['logs/report.json']\n"
    );
    std::fs::write(root.join("fastgate.toml"), &main).unwrap();
    let (preview, code, text) = migrate(&project, &["--dry-run"]);
    assert_eq!((code, text), (Some(0), main), "{preview}");
    assert!(!root.join(".fastignore").exists());
    assert!(
        preview["files"].as_array().unwrap().iter().any(|file| {
            file["diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+!/logs/report.json"))
        }),
        "{preview}"
    );
    let (applied, code, text) = migrate(&project, &[]);
    assert_eq!(code, Some(0), "{applied}");
    assert!(text.contains("min-version") && !text.contains("include-ignored"));
    assert_eq!(
        std::fs::read_to_string(root.join(".fastignore")).unwrap(),
        "logs\n!/logs/\n/logs/*\n!/logs/report.json\n"
    );
    assert_eq!(migrate(&project, &["--check"]).1, Some(0));
}

#[test]
fn config_migrate_preserves_tracked_files_under_an_old_cache_name() {
    let project = old_project();
    let root = project.dir.path();
    write(root, "bench-data/logs/dev/test-build", "a tracked input");
    project.git(&["add", "--", "bench-data"]);
    std::fs::write(
        root.join("fastgate.toml"),
        format!("{OLD_KEYS}\n[cache]\nexclude = ['logs']\n"),
    )
    .unwrap();
    let (report, code, _) = migrate(&project, &[]);
    assert_eq!(code, Some(0), "{report}");
    let lines = std::fs::read_to_string(root.join(".fastignore")).unwrap();
    let rules =
        fastgate_workspace::config::FastIgnore::parse([(".fastignore".into(), lines)].into())
            .unwrap();
    assert!(rules.keeps(Path::new("bench-data/logs/dev/test-build"), false));
    assert!(rules.skips(Path::new("bench-data/logs/dev/debug"), false));
    assert!(rules.skips(Path::new("logs/latest"), false));
}

#[test]
fn config_migrate_shows_the_change_and_writes_nothing_when_asked_to() {
    let project = old_project();
    let (dry, code, text) = migrate(&project, &["--dry-run"]);
    assert_eq!((code, text.as_str()), (Some(0), OLD_KEYS), "{dry}");
    assert_eq!(
        (&dry["changed"], &dry["dry_run"]),
        (&true.into(), &true.into())
    );
    assert_eq!(dry["files"][0]["written"], false);

    let (check, code, text) = migrate(&project, &["--check"]);
    assert_eq!((code, text.as_str()), (Some(1), OLD_KEYS), "{check}");
    assert_eq!(check["changed"], true);
}

#[test]
fn config_migrate_rewrites_in_place_keeps_comments_and_then_has_nothing_to_do() {
    let project = old_project();
    let (applied, code, text) = migrate(&project, &[]);
    assert_eq!(code, Some(0), "{applied}");
    assert_eq!(applied["files"][0]["written"], true);
    for kept in ["# keep me", "[general]", "[test]", "fail-fast = false"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }

    let (second, code, again) = migrate(&project, &["--check"]);
    assert_eq!((code, again), (Some(0), text), "{second}");
    assert_eq!(second["changed"], false);
}

#[test]
fn config_migrate_warns_when_a_power_cut_may_undo_a_write_that_landed() {
    use std::os::unix::fs::PermissionsExt;
    let project = old_project();
    let mode = |bits| {
        let mode = std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(project.dir.path(), mode).expect("chmod");
    };
    // A folder that cannot be opened takes new files, and cannot be flushed.
    mode(0o300);
    let (doc, code, text) = migrate(&project, &[]);
    mode(0o700);
    assert_eq!((code, text.contains("[general]")), (Some(0), true), "{doc}");
    assert_eq!(doc["files"][0]["written"], true, "{doc}");
    let warned = &doc["diagnostics"][0];
    assert_eq!(warned["severity"], "warning", "{doc}");
    let cause = warned["cause"].as_str().expect("cause");
    assert!(cause.contains("a power cut may undo it"), "{cause}");
}

#[cfg(feature = "schema")]
#[test]
fn config_explain_shows_builtin_debug_zero_and_project_opt_back_in() {
    let project = Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
    )]);
    let (key_doc, key_out) = project.json(
        &["config", "explain", "rust.test.profile.debug", "--json"],
        &[],
    );
    assert_eq!(key_out.status.code(), Some(0), "{key_doc}");
    assert_eq!(key_doc["default"], 0, "{key_doc}");

    let text = project.run(
        &["config", "explain", "api", "rust.test.profile.debug"],
        &[],
    );
    assert_eq!(text.status.code(), Some(0));
    let out = String::from_utf8_lossy(&text.stdout);
    assert!(
        out.contains("rust.test.profile.debug = 0   for target api"),
        "{out}"
    );
    assert!(out.contains("built-in"), "{out}");
    assert!(
        out.contains("to use the project's own value: debug = \"project\""),
        "{out}"
    );
    assert!(out.contains("in the pass key: yes"), "{out}");
    assert!(out.contains("in the build group: yes"), "{out}");

    let deps = project.run(
        &[
            "config",
            "explain",
            "api",
            "rust.test.profile.dependencies.debug",
        ],
        &[],
    );
    assert_eq!(deps.status.code(), Some(0));
    let deps_out = String::from_utf8_lossy(&deps.stdout);
    assert!(deps_out.contains("built-in"), "{deps_out}");
    assert!(
        deps_out.contains("to use the project's own value: debug = \"project\""),
        "{deps_out}"
    );

    let opted_out = Project::new(&[(
        "fastgate.toml",
        "[rust.test.profile]\ndebug = \"project\"\n[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
    )]);
    let text2 = opted_out.run(
        &["config", "explain", "api", "rust.test.profile.debug"],
        &[],
    );
    assert_eq!(text2.status.code(), Some(0));
    let out2 = String::from_utf8_lossy(&text2.stdout);
    assert!(
        out2.contains("rust.test.profile.debug = project   for target api"),
        "{out2}"
    );
    assert!(!out2.contains("to use the project's own value"), "{out2}");
}
mod migrated;
mod numbers;
mod reserve;
mod share;
mod steps;
mod versions;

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
