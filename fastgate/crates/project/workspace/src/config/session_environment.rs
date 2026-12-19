//! Inherited terminal, desktop and agent session state removed before a run can execute.

use std::ffi::OsStr;

const BUILTIN: &[&str] = &[
    // Terminal emulators and shell state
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
    "PWD",
    "SHLVL",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLORTERM",
    "LS_COLORS",
    "LSCOLORS",
    "LESS",
    "PAGER",
    "ZSH",
    "P9K_SSH",
    "P9K_TTY",
    "_P9K_SSH_TTY",
    "_P9K_TTY",
    "MISE_SHELL",
    // Agent sessions, beyond the marks that name an agent
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_PLUGIN_DATA",
    "CLAUDE_PLUGIN_ROOT",
    "CLAUDE_PROJECT_DIR",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    // Codex per-session variables (never user settings such as CODEX_HOME or CODEX_API_KEY)
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
    "CODEX_MANAGED_BY_BUN",
    "CODEX_MANAGED_BY_NPM",
    "CODEX_MANAGED_BY_PNPM",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_SHELL",
    // Desktop and login sessions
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
    "LaunchInstanceID",
    "SECURITYSESSIONID",
    "__CFBundleIdentifier",
    // systemd.exec(5), "Environment Variables in Spawned Processes". Match
    // only unit and invocation metadata. Applications can own other names
    // such as LISTEN_PORT or DATA_DIRECTORY.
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

const BUILTIN_PREFIXES: &[&str] = &["CLAUDE_CODE_", "CSWAP_", "HC_", "__MISE_"];

/// Exact `XDG_SESSION_*` names that change per login and are allowed to leave the environment,
/// unlike runtime and data directories such as `XDG_RUNTIME_DIR` or `XDG_DATA_DIRS`.
const XDG_SESSION_EXCEPTIONS: &[&str] = &[
    "XDG_SESSION_CLASS",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_EXTRA_DEVICE_ACCESS",
    "XDG_SESSION_ID",
    "XDG_SESSION_PATH",
    "XDG_SESSION_TYPE",
];

#[cfg(feature = "schema")]
pub(super) const NAME: &str = r"^[A-Za-z_][A-Za-z0-9_]*$";
const RESERVED: &[&str] = &["HOME", "PATH"];
const RESERVED_PREFIXES: &[&str] = &[fastgate_base::env::PREFIX, "FG_", "GIT_", "LD_", "XDG_"];

pub fn strips(name: &OsStr, value: &OsStr, extra: &[String], pass: &[String]) -> bool {
    name.to_str().is_some_and(|text| {
        !pass.iter().any(|item| item == text)
            && (BUILTIN.contains(&text)
                || fastgate_base::starter::is_mark(name, value)
                || XDG_SESSION_EXCEPTIONS.contains(&text)
                || BUILTIN_PREFIXES
                    .iter()
                    .any(|prefix| text.starts_with(prefix))
                || extra.iter().any(|item| item == text))
    })
}

pub fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(in crate::config) fn can_strip(name: &str) -> bool {
    is_name(name)
        && !RESERVED.contains(&name)
        && (XDG_SESSION_EXCEPTIONS.contains(&name)
            || !RESERVED_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix)))
}

pub fn can_pass(name: &str) -> bool {
    is_name(name)
        && !name.starts_with(fastgate_base::env::PREFIX)
        && !fastgate_base::env::PASS_ENV_RESERVED.contains(&name)
}

#[cfg(feature = "schema")]
pub(in crate::config) fn schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let reserved = [
        format!("^({})$", RESERVED.join("|")),
        format!("^({})", RESERVED_PREFIXES.join("|")),
    ];
    schemars::json_schema!({
        "type": "array",
        "default": [],
        "items": {
            "type": "string",
            "pattern": NAME,
            "anyOf": [
                { "enum": XDG_SESSION_EXCEPTIONS },
                { "not": { "pattern": reserved.join("|") } }
            ]
        }
    })
}

#[cfg(feature = "schema")]
pub(in crate::config) fn pass_env_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let reserved = format!(
        "^({}|({})$)",
        fastgate_base::env::PREFIX,
        fastgate_base::env::PASS_ENV_RESERVED.join("|")
    );
    schemars::json_schema!({
        "type": "array",
        "default": [],
        "items": {
            "type": "string",
            "pattern": NAME,
            "not": { "pattern": reserved }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_names_prefixes_and_xdg_session_exceptions_strip() {
        for name in [
            "CLAUDECODE",
            "AI_AGENT",
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_CI",
            "CODEX_MANAGED_BY_NPM",
            "CODEX_SANDBOX",
            "CODEX_SANDBOX_NETWORK_DISABLED",
            "CODEX_SHELL",
            "CODEX_THREAD_ID",
            "CSWAP_ACCOUNT",
            "HC_TERMINAL_ID",
            "HC_TERMINAL_SOCKET",
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "SSH_CLIENT",
            "SSH_CONNECTION",
            "SSH_TTY",
            "TMUX",
            "TMUX_PANE",
            "XDG_SESSION_ID",
            "XDG_SESSION_TYPE",
            "TERM",
            "PWD",
            "__MISE_DIFF",
            "JOURNAL_STREAM",
            "MEMORY_PRESSURE_WATCH",
            "MEMORY_PRESSURE_WRITE",
            "LISTEN_FDNAMES",
            "RUNTIME_DIRECTORY",
            "GATE_LID",
        ] {
            assert!(
                strips(OsStr::new(name), OsStr::new("1"), &[], &[]),
                "{name} should strip"
            );
        }
        for keep in [
            "PATH",
            "HOME",
            "XDG_RUNTIME_DIR",
            "XDG_DATA_DIRS",
            "XDG_CONFIG_HOME",
            "CODEX_HOME",
            "CODEX_API_KEY",
            "RUSTFLAGS",
            "CUSTOM_VAR",
            "LISTEN_PORT",
            "WATCHDOG_ENABLED",
            "TRIGGER_BUILD",
            "DATA_DIRECTORY",
        ] {
            assert!(
                !strips(OsStr::new(keep), OsStr::new("1"), &[], &[]),
                "{keep} should not strip"
            );
        }
        let pass = vec!["SSH_AUTH_SOCK".to_owned(), "DISPLAY".to_owned()];
        assert!(!strips(
            OsStr::new("SSH_AUTH_SOCK"),
            OsStr::new("1"),
            &[],
            &pass
        ));
        assert!(!strips(OsStr::new("DISPLAY"), OsStr::new("1"), &[], &pass));
        assert!(strips(OsStr::new("TERM"), OsStr::new("1"), &[], &pass));
    }

    #[test]
    fn can_strip_allows_only_exact_xdg_session_exceptions() {
        for ok in ["XDG_SESSION_ID", "XDG_SESSION_TYPE", "XDG_SESSION_CLASS"] {
            assert!(can_strip(ok), "{ok}");
        }
        for bad in [
            "XDG_RUNTIME_DIR",
            "XDG_DATA_DIRS",
            "XDG_CONFIG_HOME",
            "XDG_SESSION_UNKNOWN",
            "PATH",
            "HOME",
        ] {
            assert!(!can_strip(bad), "{bad}");
        }
    }

    #[test]
    fn can_pass_refuses_unkeyable_and_fastgate_names() {
        for ok in [
            "DISPLAY",
            "SSH_AUTH_SOCK",
            "LANG",
            "LC_ALL",
            "_CUSTOM",
            "TMPDIR_EXTRA",
        ] {
            assert!(can_pass(ok), "{ok}");
        }
        for bad in [
            "_",
            "OLDPWD",
            "PWD",
            "SHLVL",
            "INVOCATION_ID",
            "FASTGATE_LEASE_SLOTS",
            "FASTGATE_JUNIT",
            "FG_TEMP_CONTROL",
            "TMPDIR",
            "CARGO_BUILD_JOBS",
            "RUST_TEST_THREADS",
            "CMAKE_BUILD_PARALLEL_LEVEL",
            "CTEST_PARALLEL_LEVEL",
            "APP_*",
        ] {
            assert!(!can_pass(bad), "{bad}");
        }
    }
}
