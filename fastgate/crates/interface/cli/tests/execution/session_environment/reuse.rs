//! Session-variable stripping, fixed locale, environment miss names, and strict mode.

use crate::common::{self, Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;

pub(super) const RUST_TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
cache-inputs = 'declared'\n";

const COUNTED_SOURCE: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(b"ran\n").unwrap();
}
"#;

const NOISE_NAMES: &[&str] = &[
    // Existing built-in names
    "HC_SCOPE",
    "HC_TERMINAL_ID",
    "HC_TERMINAL_SOCKET",
    "OSC7577_TOKEN",
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "TERM_SESSION_ID",
    "TMUX",
    "TMUX_PANE",
    "WEZTERM_PANE",
    "WT_SESSION",
    "WINDOWID",
    "ALACRITTY_LOG",
    "ALACRITTY_SOCKET",
    "ALACRITTY_WINDOW_ID",
    "KITTY_LISTEN_ON",
    "KITTY_PID",
    "KITTY_PUBLIC_KEY",
    "KONSOLE_DBUS_SERVICE",
    "KONSOLE_DBUS_SESSION",
    "KONSOLE_DBUS_WINDOW",
    "KONSOLE_VERSION",
    "SHELL_SESSION_ID",
    "GNOME_TERMINAL_SCREEN",
    "GNOME_TERMINAL_SERVICE",
    "VTE_VERSION",
    "COLORFGBG",
    "TERMINATOR_DBUS_NAME",
    "TERMINATOR_DBUS_PATH",
    "TERMINATOR_UUID",
    "TILIX_ID",
    "WEZTERM_UNIX_SOCKET",
    "WT_PROFILE_ID",
    "STY",
    "ZELLIJ",
    "ZELLIJ_PANE_ID",
    "ZELLIJ_SESSION_NAME",
    "TERMINAL_EMULATOR",
    "VSCODE_GIT_ASKPASS_EXTRA_ARGS",
    "VSCODE_GIT_ASKPASS_MAIN",
    "VSCODE_GIT_ASKPASS_NODE",
    "VSCODE_GIT_IPC_HANDLE",
    "VSCODE_INJECTION",
    "VSCODE_IPC_HOOK_CLI",
    "OLDPWD",
    "SHLVL",
    "INVOCATION_ID",
    "_P9K_SSH_TTY",
    "__MISE_SESSION",
    "__MISE_ZSH_ACTIVATE_PATH",
    "__MISE_DIFF",
    "__MISE_ORIG_PATH",
    "__MISE_ZSH_CHPWD_RAN",
    "__MISE_ZSH_PRECMD_RUN",
    // Agent and herdr sessions
    "CLAUDECODE",
    "AI_AGENT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_PLUGIN_DATA",
    "CLAUDE_PLUGIN_ROOT",
    "CLAUDE_PROJECT_DIR",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    "GEMINI_CLI",
    "CODEX_THREAD_ID",
    "CODEX_SHELL",
    "CSWAP_ACCOUNT",
    "CSWAP_GUARD",
    // Desktop and login
    "LaunchInstanceID",
    "SECURITYSESSIONID",
    "__CFBundleIdentifier",
    "DBUS_SESSION_BUS_ADDRESS",
    "DESKTOP_SESSION",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "GDMSESSION",
    "GNOME_DESKTOP_SESSION_ID",
    "GNOME_SETUP_DISPLAY",
    "GPG_AGENT_INFO",
    "SSH_AUTH_SOCK",
    "SSH_CLIENT",
    "SSH_CONNECTION",
    "SSH_TTY",
    "QT_ACCESSIBILITY",
    "QT_IM_MODULE",
    "QT_IM_MODULES",
    "GTK_MODULES",
    "XMODIFIERS",
    "XDG_SESSION_CLASS",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_EXTRA_DEVICE_ACCESS",
    "XDG_SESSION_ID",
    "XDG_SESSION_PATH",
    "XDG_SESSION_TYPE",
    // Terminal and shell
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLORTERM",
    "LS_COLORS",
    "LSCOLORS",
    "LESS",
    "PAGER",
    "PWD",
    "ZSH",
    "P9K_SSH",
    "P9K_TTY",
    "_P9K_TTY",
    "MISE_SHELL",
    // systemd and wrappers
    "JOURNAL_STREAM",
    "MANAGERPID",
    "SYSTEMD_EXEC_PID",
    "GATE_LID",
];

pub(super) struct Project {
    pub(super) sample: Sample,
    runtime: tempfile::TempDir,
}

impl Project {
    pub(super) fn new(config: &str, source: &str) -> Self {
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
        fs::write(dir.join("fastgate.toml"), config).unwrap();
        common::git(dir, &["add", "-A"]);
        common::git(dir, &["commit", "-qm", "session env fixture"]);
        let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
        Self { sample, runtime }
    }

    pub(super) fn run_target(
        &self,
        target: &str,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> (i32, Value) {
        let mut args = vec!["run", "--json"];
        args.extend_from_slice(extra);
        args.push(target);
        let (mut command, _runtime) = fixture::command(
            self.sample.dir.path(),
            &self.sample.home.path().join("fastgate"),
        );
        let shared = self.runtime.path();
        let out = command
            .env("FASTGATE_PRIVATE_QUEUE", shared)
            .env("FG_TEST_RUNTIME", common::scratch_runtime(shared))
            .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1)
            .envs(env.iter().copied())
            .args(&args)
            .output()
            .expect("the binary runs");
        let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            panic!(
                "no JSON run receipt\n{}\n{}",
                stdout(&out),
                common::stderr(&out)
            )
        });
        (code(&out), report)
    }

    pub(super) fn invoke(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let (mut command, _runtime) = fixture::command(
            self.sample.dir.path(),
            &self.sample.home.path().join("fastgate"),
        );
        let shared = self.runtime.path();
        command
            .env("FASTGATE_PRIVATE_QUEUE", shared)
            .env("FG_TEST_RUNTIME", common::scratch_runtime(shared))
            .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1)
            .envs(env.iter().copied())
            .args(args)
            .output()
            .expect("the binary runs")
    }

    pub(super) fn count(&self) -> usize {
        fs::read_to_string(self.sample.dir.path().join(".git/executions"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    pub(super) fn assert_reuses_origin(
        &self,
        target: &str,
        env: &[(&str, &str)],
        first_origin: &str,
    ) {
        let mut origin = first_origin.to_owned();
        let mut last = Value::Null;
        for _ in 0..5 {
            let before = self.count();
            let (exit, report) = self.run_target(target, &[], env);
            assert_eq!(exit, 0, "{report}");
            let cache = &report["targets"][0]["cache"];
            assert_eq!(
                cache["origin"].as_str(),
                Some(origin.as_str()),
                "missed previous pass: {report}"
            );
            if self.count() == before {
                assert_eq!(cache["state"], "reused", "{report}");
                assert_eq!(
                    report["targets"][0]["reused"]["origin"].as_str(),
                    Some(origin.as_str()),
                    "{report}"
                );
                return;
            }
            assert_eq!(cache["state"], "sampled", "{report}");
            origin = report["run_id"].as_str().unwrap().to_owned();
            last = report;
        }
        panic!("target never reused its pass: {last}");
    }
}

#[test]
fn noise_variables_and_inherited_locale_reuse_every_pass() {
    let project = Project::new(RUST_TARGET, COUNTED_SOURCE);
    let mut env_one: Vec<(&str, &str)> = NOISE_NAMES.iter().map(|&n| (n, "terminal-one")).collect();
    env_one.extend([
        ("LANG", "en_US.UTF-8"),
        ("LANGUAGE", "en_US:en"),
        ("LC_ALL", "en_US.UTF-8"),
        ("LC_TIME", "de_DE.UTF-8"),
    ]);
    let (exit, first) = project.run_target("rust", &[], &env_one);
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");

    let mut env_two: Vec<(&str, &str)> = NOISE_NAMES.iter().map(|&n| (n, "terminal-two")).collect();
    env_two.extend([
        ("LANG", "C"),
        ("LANGUAGE", "C"),
        ("LC_ALL", "C"),
        ("LC_TIME", "fr_FR.UTF-8"),
    ]);
    project.assert_reuses_origin("rust", &env_two, first["run_id"].as_str().unwrap());
}

#[test]
fn removed_variables_are_unset_and_fixed_locale_is_set_in_both_runs() {
    let source = r#"#[test]
fn inspect_env() {
    let names = [
        "CLAUDECODE",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "CSWAP_ACCOUNT",
        "HC_TERMINAL_SOCKET",
        "DISPLAY",
        "XDG_SESSION_ID",
        "TERM",
        "PWD",
        "JOURNAL_STREAM",
        "GATE_LID",
        "LANG",
        "LANGUAGE",
        "LC_TIME",
        "LC_ALL",
    ];
    let mut out = String::new();
    for name in names {
        let value = std::env::var(name).unwrap_or_else(|_| "<unset>".into());
        out.push_str(&format!("{name}={value}\n"));
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/observed");
    std::fs::write(path, out).unwrap();
}
"#;
    let config = format!(
        "{RUST_TARGET}\n[target.explicit]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
         cache-inputs = 'declared'\nenv = {{ CLAUDECODE = 'from-target', LC_ALL = 'C' }}\n"
    );
    let project = Project::new(&config, source);
    let read_observed =
        || fs::read_to_string(project.sample.dir.path().join(".git/observed")).unwrap();

    for (tag, lang) in [("first", "en_US.UTF-8"), ("second", "fr_FR.UTF-8")] {
        let (exit, report) = project.run_target(
            "rust",
            &["--no-cache"],
            &[
                ("CLAUDECODE", tag),
                ("CLAUDE_CODE_SESSION_ID", tag),
                ("CODEX_THREAD_ID", tag),
                ("CSWAP_ACCOUNT", tag),
                ("HC_TERMINAL_SOCKET", tag),
                ("DISPLAY", ":99"),
                ("XDG_SESSION_ID", tag),
                ("TERM", "xterm-256color"),
                ("PWD", "/tmp"),
                ("JOURNAL_STREAM", "9:12345"),
                ("GATE_LID", "1"),
                ("LANG", lang),
                ("LANGUAGE", lang),
                ("LC_TIME", lang),
                ("LC_ALL", lang),
            ],
        );
        assert_eq!(exit, 0, "{report}");
        let observed = read_observed();
        for name in [
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_THREAD_ID",
            "CSWAP_ACCOUNT",
            "HC_TERMINAL_SOCKET",
            "DISPLAY",
            "XDG_SESSION_ID",
            "TERM",
            "PWD",
            "JOURNAL_STREAM",
            "GATE_LID",
            "LANG",
            "LANGUAGE",
            "LC_TIME",
        ] {
            assert!(
                observed.contains(&format!("{name}=<unset>\n")),
                "run {tag}: expected {name} unset:\n{observed}"
            );
        }
        assert!(
            observed.contains("LC_ALL=C.UTF-8\n"),
            "run {tag}: expected LC_ALL=C.UTF-8:\n{observed}"
        );
    }

    let (exit, report) = project.run_target(
        "explicit",
        &["--no-cache"],
        &[("CLAUDECODE", "ambient"), ("LC_ALL", "en_US.UTF-8")],
    );
    assert_eq!(exit, 0, "{report}");
    let observed = read_observed();
    assert!(
        observed.contains("CLAUDECODE=from-target\n"),
        "explicit target env should win:\n{observed}"
    );
    assert!(
        observed.contains("LC_ALL=C\n"),
        "explicit target LC_ALL should win:\n{observed}"
    );
}

#[test]
fn undeclared_variable_change_misses_and_names_the_variable() {
    let project = Project::new(RUST_TARGET, COUNTED_SOURCE);
    let (exit, first) =
        project.run_target("rust", &[], &[("FIXTURE_CUSTOM_INPUT", "secret-alpha")]);
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");

    let (exit, second) =
        project.run_target("rust", &[], &[("FIXTURE_CUSTOM_INPUT", "secret-beta")]);
    assert_eq!(exit, 0, "{second}");
    assert_eq!(project.count(), 2, "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");

    let cache = &second["targets"][0]["cache"];
    assert_eq!(
        cache["changed"],
        serde_json::json!(["environment"]),
        "{second}"
    );
    assert_eq!(
        cache["changed_environment"],
        serde_json::json!(["FIXTURE_CUSTOM_INPUT"]),
        "{second}"
    );
    let why = cache["why"].as_str().unwrap_or_default();
    assert!(why.contains("FIXTURE_CUSTOM_INPUT"), "{second}");
    assert!(
        !why.contains("secret-alpha") && !why.contains("secret-beta"),
        "{second}"
    );

    let why_json_out = project.invoke(&["why", "rust", "--json"], &[]);
    assert_eq!(code(&why_json_out), 0, "{}", stdout(&why_json_out));
    let why_doc: Value = serde_json::from_slice(&why_json_out.stdout).unwrap();
    assert_eq!(
        why_doc["explanation"]["cache"]["changed_environment"],
        serde_json::json!(["FIXTURE_CUSTOM_INPUT"]),
        "{why_doc}"
    );

    let why_text_out = project.invoke(&["why", "rust"], &[]);
    assert_eq!(code(&why_text_out), 0, "{}", stdout(&why_text_out));
    let why_text = stdout(&why_text_out);
    assert!(why_text.contains("FIXTURE_CUSTOM_INPUT"), "{why_text}");
    assert!(!why_text.contains("secret-beta"), "{why_text}");
}

#[test]
fn strict_mode_passes_only_declared_names_and_tool_list() {
    let source = r#"#[test]
fn check_strict_env() {
    use std::io::Write;
    let count_path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count_path).unwrap();
    file.write_all(b"ran\n").unwrap();

    assert_eq!(std::env::var("DECLARED_VAR").as_deref(), Ok("from-config"));
    assert!(std::env::var_os("PATH").is_some(), "PATH missing");
    assert!(std::env::var_os("HOME").is_some(), "HOME missing");
    assert_eq!(std::env::var("LC_ALL").as_deref(), Ok("C.UTF-8"));
    assert!(std::env::var_os("AMBIENT_EXTRA").is_none(), "AMBIENT_EXTRA leaked");
    assert!(std::env::var_os("USER").is_none(), "USER leaked");
    assert!(std::env::var_os("XDG_RUNTIME_DIR").is_none(), "XDG_RUNTIME_DIR leaked");
    let passed = std::env::var("ALLOWED_PASS").unwrap_or_else(|_| "<unset>".into());
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/passed");
    std::fs::write(path, passed).unwrap();
}
"#;
    let config = format!(
        "[cache]\nenv-mode = 'strict'\npass-env = ['ALLOWED_PASS']\n\n{RUST_TARGET}env = {{ DECLARED_VAR = 'from-config' }}\n"
    );
    let project = Project::new(&config, source);

    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[
            ("ALLOWED_PASS", "pass-one"),
            ("AMBIENT_EXTRA", "noise-one"),
            ("USER", "alice"),
        ],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    assert_eq!(
        fs::read_to_string(project.sample.dir.path().join(".git/passed")).unwrap(),
        "pass-one"
    );

    // Changing an undeclared ambient variable still reuses the pass in strict mode.
    project.assert_reuses_origin(
        "rust",
        &[
            ("ALLOWED_PASS", "pass-one"),
            ("AMBIENT_EXTRA", "noise-two"),
            ("USER", "bob"),
        ],
        first["run_id"].as_str().unwrap(),
    );

    // Changing a pass-env variable misses, runs fresh with the new value, and names it.
    let before = project.count();
    let (exit, changed) = project.run_target(
        "rust",
        &[],
        &[
            ("ALLOWED_PASS", "pass-two"),
            ("AMBIENT_EXTRA", "noise-two"),
            ("USER", "bob"),
        ],
    );
    assert_eq!(exit, 0, "{changed}");
    assert_eq!(project.count(), before + 1, "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
    assert_eq!(
        fs::read_to_string(project.sample.dir.path().join(".git/passed")).unwrap(),
        "pass-two"
    );
    assert_eq!(
        changed["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["ALLOWED_PASS"]),
        "{changed}"
    );
}
