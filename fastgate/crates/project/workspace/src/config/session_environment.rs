//! Inherited terminal, desktop and agent session state removed before a run can execute.

use fastgate_base::env::{fixed_locale, fold_name, is_locale_name};
use std::ffi::{OsStr, OsString};
use std::path::Path;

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
    // Agent settings folders and session state. Credentials such as CODEX_API_KEY stay.
    "CODEX_VERSION",
    "CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
    "CODEX_MANAGED_BY_BUN",
    "CODEX_MANAGED_BY_NPM",
    "CODEX_MANAGED_BY_PNPM",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_SHELL",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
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
    // only invocation IDs, service protocol state and pressure monitors.
    // Hook and directory settings can also be application inputs.
    "INVOCATION_ID",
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
    "JOURNAL_STREAM",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "CPU_PRESSURE_WATCH",
    "CPU_PRESSURE_WRITE",
    "IO_PRESSURE_WATCH",
    "IO_PRESSURE_WRITE",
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
const NAME: &str = r"^[A-Za-z_][A-Za-z0-9_]*$";
const RESERVED: &[&str] = &["HOME", "PATH"];
const RESERVED_PREFIXES: &[&str] = &[fastgate_base::env::PREFIX, "FG_", "GIT_", "LD_", "XDG_"];

pub fn strips(name: &OsStr, value: &OsStr, extra: &[String], pass: &[String]) -> bool {
    name.to_str().is_some_and(|text| {
        !pass.iter().any(|item| item == text)
            && (BUILTIN.contains(&text)
                || fastgate_base::starter::is_mark(name, value)
                || fastgate_base::starter::is_shell_default(text, value)
                || XDG_SESSION_EXCEPTIONS.contains(&text)
                || BUILTIN_PREFIXES
                    .iter()
                    .any(|prefix| text.starts_with(prefix))
                || extra.iter().any(|item| item == text))
    })
}

/// Inherited session variables a process must not see, and the fixed `LC_ALL` it needs when
/// fastgate's own process holds another locale.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Filtered {
    pub gone: Vec<OsString>,
    pub locale: Option<&'static str>,
}

impl Filtered {
    pub fn of(keep: &[String], remove: &[String]) -> Self {
        let locale = fixed_locale();
        let passed = |name: &str| {
            let folded = fold_name(name.to_owned());
            keep.iter().any(|item| fold_name(item.clone()) == folded)
        };
        let pass_other_locale = keep.iter().any(|name| {
            let folded = fold_name(name.clone());
            is_locale_name(&folded) && folded != "LC_ALL"
        });
        let other_locale = |name: &str| {
            let folded = fold_name(name.to_owned());
            is_locale_name(&folded) && !passed(name) && (folded != "LC_ALL" || pass_other_locale)
        };
        let gone = std::env::vars_os()
            .filter(|(name, value)| {
                strips(name, value, remove, keep)
                    || (locale.is_some() && name.to_str().is_some_and(other_locale))
            })
            .map(|(name, _)| name)
            .collect();
        Self {
            gone,
            locale: locale
                .filter(|_| !passed("LC_ALL") && !pass_other_locale)
                .filter(|want| std::env::var_os("LC_ALL").as_deref() != Some(OsStr::new(*want))),
        }
    }
}

/// Match inherited PATH entries and any folder that the toolchain could add back.
/// Path compares components, so a trailing separator makes no difference.
pub fn removes_folder(entry: &Path, remove: &[String]) -> bool {
    if remove.is_empty() || !entry.is_absolute() {
        return false;
    }
    if cfg!(windows) {
        let Some(entry) = entry.to_str() else {
            return false;
        };
        let entry = windows_folder(entry);
        return remove.iter().any(|name| entry == windows_folder(name));
    }
    remove.iter().any(|name| entry == Path::new(name))
}

fn windows_folder(name: &str) -> std::path::PathBuf {
    name.replace('\\', "/").to_lowercase().into()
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
    fn windows_search_folders_match_across_case_and_separators() {
        assert_eq!(
            windows_folder(r"c:\Tools\bin\"),
            windows_folder("C:/tools/BIN")
        );
        assert_eq!(
            windows_folder(r"\\Host\Share"),
            windows_folder("//host/share/")
        );
        assert_ne!(windows_folder("D:/bin"), windows_folder("C:/bin"));
    }

    #[test]
    fn builtin_names_prefixes_and_xdg_session_exceptions_strip() {
        for name in [
            "CLAUDECODE",
            "AI_AGENT",
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_HOME",
            "CODEX_SQLITE_HOME",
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
            "CODEX_API_KEY",
            "RUSTFLAGS",
            "CUSTOM_VAR",
            "LISTEN_PORT",
            "WATCHDOG_ENABLED",
            "TRIGGER_BUILD",
            "DATA_DIRECTORY",
            "REMOTE_ADDR",
            "EXIT_STATUS",
            "CACHE_DIRECTORY",
            "RUNTIME_DIRECTORY",
            "TRIGGER_PATH",
            "MAINPID",
            "PIDFILE",
            "SERVICE_RESULT",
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
            "PYTEST_XDIST_AUTO_NUM_WORKERS",
            "APP_*",
        ] {
            assert!(!can_pass(bad), "{bad}");
        }
    }
}
