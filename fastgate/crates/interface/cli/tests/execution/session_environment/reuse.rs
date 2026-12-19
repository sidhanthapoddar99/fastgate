//! Session-variable stripping, fixed locale, environment miss names, and strict mode.

use crate::common::{Sample, assert_reused, code, commit, document, fixture, stdout};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) const RUST_TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
cache-inputs = 'declared'\n";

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
    "XDG_SEAT",
    "XDG_VTNR",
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
    // systemd unit and invocation metadata
    "INVOCATION_ID",
    "RUNTIME_DIRECTORY",
    "STATE_DIRECTORY",
    "CACHE_DIRECTORY",
    "LOGS_DIRECTORY",
    "CONFIGURATION_DIRECTORY",
    "CREDENTIALS_DIRECTORY",
    "MAINPID",
    "MAINPIDFDID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "LISTEN_FDS",
    "LISTEN_PID",
    "LISTEN_PIDFDID",
    "LISTEN_FDNAMES",
    "NOTIFY_SOCKET",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
    "SYSTEMD_EXEC_PID",
    "LOG_NAMESPACE",
    "JOURNAL_STREAM",
    "SERVICE_RESULT",
    "EXIT_CODE",
    "EXIT_STATUS",
    "MONITOR_SERVICE_RESULT",
    "MONITOR_EXIT_CODE",
    "MONITOR_EXIT_STATUS",
    "MONITOR_INVOCATION_ID",
    "MONITOR_UNIT",
    "PIDFILE",
    "REMOTE_ADDR",
    "REMOTE_PORT",
    "SO_COOKIE",
    "TRIGGER_UNIT",
    "TRIGGER_PATH",
    "TRIGGER_TIMER_REALTIME_USEC",
    "TRIGGER_TIMER_MONOTONIC_USEC",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "CPU_PRESSURE_WATCH",
    "CPU_PRESSURE_WRITE",
    "IO_PRESSURE_WATCH",
    "IO_PRESSURE_WRITE",
    "FDSTORE",
    "DEBUG_INVOCATION",
    // Wrappers
    "GATE_LID",
];

pub(super) struct Project {
    pub(super) sample: Sample,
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
        crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
        commit(dir, "session env fixture");
        Self { sample }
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
        let config =
            crate::common::project_text(self.sample.dir.path().join("fastgate.toml")).unwrap();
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

#[test]
fn noise_variables_and_inherited_locale_reuse_every_pass() {
    let project = Project::new(RUST_TARGET, PROBE);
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
    let config = format!(
        "{RUST_TARGET}\n[target.explicit]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
         cache-inputs = 'declared'\nenv = {{ CLAUDECODE = 'from-target', LC_ALL = 'C' }}\n"
    );
    let project = Project::new(&config, PROBE);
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
            assert_eq!(project.seen(name), None, "run {tag}: {name}");
        }
        let locale = project.seen("LC_ALL");
        assert_eq!(locale.as_deref(), Some("C.UTF-8"), "run {tag}");
    }

    let (exit, report) = project.run_target(
        "explicit",
        &["--no-cache"],
        &[("CLAUDECODE", "ambient"), ("LC_ALL", "en_US.UTF-8")],
    );
    assert_eq!(exit, 0, "{report}");
    // The target's own settings win.
    assert_eq!(project.seen("CLAUDECODE").as_deref(), Some("from-target"));
    assert_eq!(project.seen("LC_ALL").as_deref(), Some("C"));
}

#[test]
fn undeclared_variable_change_misses_and_names_the_variable() {
    let project = Project::new(RUST_TARGET, PROBE);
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
    let config = format!(
        "[cache]\nenv-mode = 'strict'\npass-env = ['ALLOWED_PASS']\n\n{RUST_TARGET}env = {{ DECLARED_VAR = 'from-config' }}\n"
    );
    let project = Project::new(&config, PROBE);
    let assert_declared_only = |allowed: &str| {
        for (name, value) in [
            ("DECLARED_VAR", "from-config"),
            ("LC_ALL", "C.UTF-8"),
            ("ALLOWED_PASS", allowed),
        ] {
            assert_eq!(project.seen(name).as_deref(), Some(value), "{name}");
        }
        for name in ["PATH", "HOME"] {
            assert!(project.seen(name).is_some(), "{name} missing");
        }
        for name in ["AMBIENT_EXTRA", "USER", "XDG_RUNTIME_DIR"] {
            assert_eq!(project.seen(name), None, "{name} leaked");
        }
    };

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
    assert_declared_only("pass-one");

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
    assert_declared_only("pass-one");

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
    assert_declared_only("pass-two");
    assert_eq!(
        changed["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["ALLOWED_PASS"]),
        "{changed}"
    );
}
