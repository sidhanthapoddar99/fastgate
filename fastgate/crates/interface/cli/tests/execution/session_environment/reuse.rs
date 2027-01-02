//! Session-variable stripping, fixed locale, environment miss names, and strict mode.

use super::noise::NOISE_NAMES;
use crate::common::{Sample, assert_reused, code, commit, document, fixture, stdout};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The check of [`app`].
pub(super) const UNIT: &str = "app.unit";

/// The boundary of the fixture's package. Its check is the unit tests, with `more` as another option
/// of theirs.
pub(super) fn app(more: &str) -> String {
    format!(
        "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
         case-limit: 30s\ntest:\n  unit:\n    programs: [lib]\n    {more}\n"
    )
}

/// A test that counts its run and leaves its environment for [`Project::seen`].
pub(super) const PROBE: &str = r#"#[test]
fn probe() {
    use std::{io::Write, os::unix::ffi::OsStrExt};
    let git = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".git");
    let mut open = std::fs::OpenOptions::new();
    let mut runs = open.create(true).append(true).open(git.join("executions")).unwrap();
    runs.write_all(b"ran\n").unwrap();
    let mut dump = Vec::new();
    for (name, value) in std::env::vars_os() {
        dump.extend([name.as_bytes(), b"=", value.as_bytes(), b"\0"].concat());
    }
    std::fs::write(git.join("env"), dump).unwrap();
}
"#;

/// The environment a process left in `path`, with a zero byte between the variables.
pub(super) fn env_dump(path: &Path) -> BTreeMap<String, String> {
    let raw = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut map = BTreeMap::new();
    for entry in String::from_utf8_lossy(&raw)
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        let (key, value) = entry
            .split_once('=')
            .unwrap_or_else(|| panic!("invalid env record {entry:?}"));
        map.insert(key.to_owned(), value.to_owned());
    }
    map
}

pub(super) struct Project {
    pub(super) sample: Sample,
}

impl Project {
    /// The package with these `checks` for the project, and [`app`] or another boundary.
    pub(super) fn new(checks: &str, app: &str, source: &str) -> Self {
        let config = [("fastgate.yaml", checks), ("boundaries/app.yaml", app)];
        Self::of(&config, source)
    }

    pub(super) fn of(config: &[(&str, &str)], source: &str) -> Self {
        let sample = Sample::new();
        let dir = sample.dir.path();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = 'session-env-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), source).unwrap();
        fs::write(dir.join(".gitignore"), "/target\n").unwrap();
        fixture::lock(dir, "session-env-fixture");
        sample.config(config);
        commit(dir, "session env fixture");
        Self { sample }
    }

    pub(super) fn run_target(
        &self,
        target: &str,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> (i32, Value) {
        let mut args = vec!["run", "--only", "tests", "--json"];
        args.extend_from_slice(extra);
        args.push(target);
        let (report, exit) = document(&self.invoke(&args, env));
        (exit, report)
    }

    pub(super) fn invoke(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let mut command = self.sample.kept_command();
        let command = command.envs(env.iter().copied()).args(args);
        command.output().expect("the binary runs")
    }

    /// The variable `name` as the last [`PROBE`] read it.
    pub(super) fn seen(&self, name: &str) -> Option<String> {
        env_dump(&self.sample.dir.path().join(".git/env")).remove(name)
    }

    /// Checks what the last [`PROBE`] read for each variable, `None` for one that was unset.
    #[track_caller]
    pub(super) fn assert_seen(&self, expected: &[(&str, Option<&str>)]) {
        let config = self.sample.dir.path().join(".fastgate/fastgate.yaml");
        let config = fs::read_to_string(config).unwrap();
        for (name, value) in expected {
            assert_eq!(self.seen(name).as_deref(), *value, "{name} with {config}");
        }
    }

    pub(super) fn count(&self) -> usize {
        fs::read_to_string(self.sample.dir.path().join(".git/executions"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// Runs `target` with `env`, and checks that it reuses the pass of the run `origin` and runs no
    /// case.
    pub(super) fn assert_reuses_origin(&self, target: &str, env: &[(&str, &str)], origin: &str) {
        let before = self.count();
        let (exit, report) = self.run_target(target, &[], env);
        assert_eq!(exit, 0, "{report}");
        assert_eq!(self.count(), before, "{report}");
        assert_reused(&report, &[target]);
        let row = &report["targets"][0];
        assert_eq!(row["cache"]["origin"], origin, "{report}");
        assert_eq!(row["reused"]["origin"], origin, "{report}");
    }
}

/// The names that an application sets for its own use, also those that systemd knows too.
const OF_THE_PROJECT: [&str; 3] = ["FIXTURE_CUSTOM_INPUT", "LISTEN_PORT", "REMOTE_ADDR"];

/// The environment of a shell whose session, terminal and unit say `noise` and whose locale is
/// `locale`, with `own` for each name of [`OF_THE_PROJECT`].
fn shell<'a>(noise: &'a str, locale: &'a str, own: &'a str) -> Vec<(&'a str, &'a str)> {
    let locales = ["LANG", "LANGUAGE", "LC_ALL", "LC_TIME"].map(|name| (name, locale));
    let same = [("CACHE_DIRECTORY", "/fixture/cache"), ("EXIT_CODE", "42")];
    let noise = NOISE_NAMES.iter().map(|name| (*name, noise));
    let own = OF_THE_PROJECT.map(|name| (name, own));
    noise.chain(locales).chain(own).chain(same).collect()
}

/// That the last [`PROBE`] saw what the project sets, and nothing that `noise` told.
#[track_caller]
fn assert_saw_only_the_projects(project: &Project, noise: &str, own: &str) {
    for name in NOISE_NAMES {
        // A shell on the way sets a few of them anew.
        assert_ne!(project.seen(name).as_deref(), Some(noise), "{name}");
    }
    let unset = "CLAUDECODE CLAUDE_CODE_SESSION_ID CODEX_THREAD_ID CSWAP_ACCOUNT DISPLAY \
                 HC_TERMINAL_SOCKET XDG_SESSION_ID TERM COLORTERM FASTGATE_DISPLAY_TERM PWD \
                 JOURNAL_STREAM MEMORY_PRESSURE_WATCH GATE_LID LANG LANGUAGE LC_TIME";
    for name in unset.split_whitespace() {
        assert_eq!(project.seen(name), None, "{name}");
    }
    project.assert_seen(&[
        ("LC_ALL", Some("C.UTF-8")),
        ("CACHE_DIRECTORY", Some("/fixture/cache")),
        ("EXIT_CODE", Some("42")),
    ]);
    project.assert_seen(&OF_THE_PROJECT.map(|name| (name, Some(own))));
}

/// What a session, a terminal, a login, a systemd unit and a locale set reaches no test and changes
/// no key. Every other variable does both, and the report names it without its value. A value that
/// the check sets itself wins.
#[test]
fn a_test_sees_and_counts_every_variable_but_noise_and_the_locale() {
    let explicit = "  explicit:\n    programs: [lib]\n    env: { CLAUDECODE: from-target, LC_ALL: C, \
                    MEMORY_PRESSURE_WATCH: first }\n";
    let project = Project::new("", &(app("") + explicit), PROBE);
    let one = shell("shell-one", "en_US.UTF-8", "secret-alpha");
    let (exit, first) = project.run_target(UNIT, &[], &one);
    assert_eq!((exit, project.count()), (0, 1), "{first}");
    assert_saw_only_the_projects(&project, "shell-one", "secret-alpha");

    let two = shell("shell-two", "fr_FR.UTF-8", "secret-alpha");
    project.assert_reuses_origin(UNIT, &two, first["run_id"].as_str().unwrap());
    let (exit, fresh) = project.run_target(UNIT, &["--no-cache"], &two);
    assert_eq!((exit, project.count()), (0, 2), "{fresh}");
    assert_saw_only_the_projects(&project, "shell-two", "secret-alpha");

    let changed = shell("shell-two", "fr_FR.UTF-8", "secret-beta");
    let (exit, second) = project.run_target(UNIT, &[], &changed);
    assert_eq!((exit, project.count()), (0, 3), "{second}");
    assert_saw_only_the_projects(&project, "shell-two", "secret-beta");
    let target = &second["targets"][0];
    assert!(target["reused"].is_null(), "{second}");
    let names = serde_json::json!(OF_THE_PROJECT);
    assert_eq!(
        target["cache"]["changed"],
        serde_json::json!(["environment"])
    );
    assert_eq!(target["cache"]["changed_environment"], names, "{second}");
    let why = target["cache"]["why"].as_str().unwrap_or_default();
    assert!(why.contains("FIXTURE_CUSTOM_INPUT"), "{second}");
    assert!(!why.contains("secret-"), "{second}");

    let out = project.invoke(&["why", UNIT, "--json"], &[]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let why: Value = serde_json::from_slice(&out.stdout).unwrap();
    let told = &why["explanation"]["cache"]["changed_environment"];
    assert_eq!(told, &names, "{why}");
    let out = project.invoke(&["why", UNIT], &[]);
    let text = stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    assert!(text.contains("FIXTURE_CUSTOM_INPUT"), "{text}");
    assert!(!text.contains("secret-"), "{text}");

    let (exit, report) = project.run_target("app.explicit", &["--no-cache"], &one);
    assert_eq!(exit, 0, "{report}");
    project.assert_seen(&[
        ("CLAUDECODE", Some("from-target")),
        ("LC_ALL", Some("C")),
        ("MEMORY_PRESSURE_WATCH", Some("first")),
    ]);
}

/// Strict mode leaves out every other name, also one that no shell can set as a variable, the
/// loader's path and the terminal's. None of them changes the key.
#[test]
fn strict_mode_passes_only_declared_names_and_tool_list() {
    let checks = "checks: { variables: { mode: strict, keep: [ALLOWED_PASS] } }\n";
    let project = Project::new(checks, &app("env: { DECLARED_VAR: from-config }"), PROBE);
    let shell = |allowed, other| {
        let left_out = [
            "AMBIENT_EXTRA",
            "USER",
            "my-mode",
            "BASH_FUNC_helper%%",
            "TERM",
            "COLORTERM",
            "LD_LIBRARY_PATH",
        ];
        let left_out = left_out.map(|name| (name, other));
        [&[("ALLOWED_PASS", allowed)][..], &left_out].concat()
    };
    let assert_declared_only = |allowed: &str, other: &str| {
        project.assert_seen(&[
            ("DECLARED_VAR", Some("from-config")),
            ("LC_ALL", Some("C.UTF-8")),
            ("ALLOWED_PASS", Some(allowed)),
            ("XDG_RUNTIME_DIR", None),
        ]);
        for name in ["PATH", "HOME"] {
            assert!(project.seen(name).is_some(), "{name} missing");
        }
        // Cargo and fastgate set a loader path of their own.
        for (name, value) in env_dump(&project.sample.dir.path().join(".git/env")) {
            assert!(!value.contains(other), "{name} leaked: {value}");
        }
    };

    let (exit, first) = project.run_target(UNIT, &[], &shell("pass-one", "/noise-one"));
    assert_eq!((exit, project.count()), (0, 1), "{first}");
    assert_declared_only("pass-one", "/noise-one");

    let origin = first["run_id"].as_str().unwrap();
    project.assert_reuses_origin(UNIT, &shell("pass-one", "/noise-two"), origin);

    // Changing a kept variable misses, runs fresh with the new value, and names it.
    let (exit, changed) = project.run_target(UNIT, &[], &shell("pass-two", "/noise-two"));
    assert_eq!((exit, project.count()), (0, 2), "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
    assert_declared_only("pass-two", "/noise-two");
    assert_eq!(
        changed["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["ALLOWED_PASS"]),
        "{changed}"
    );
}
