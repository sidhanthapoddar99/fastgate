//! The environment variables fastgate reads or sets, named once so every crate spells them the same.
//! A name a user, a child process or a second crate sees belongs here; a private handoff between
//! two places in one crate stays beside its code.

/// The start every fastgate variable shares.
pub const PREFIX: &str = "FASTGATE_";

// The lease a process runs under.

/// The variable that names the lease a process runs under, so a fastgate started inside it takes
/// no second share of the machine.
pub const LEASE_ENV: &str = "FASTGATE_LEASE";

/// The variable that lists the lease's slots, as `name=count` joined by `,`.
pub const SLOTS_ENV: &str = "FASTGATE_LEASE_SLOTS";

/// The variable that gives the lease's threads.
pub const THREADS_ENV: &str = "FASTGATE_LEASE_THREADS";

/// The variable that gives the lease's memory in bytes.
pub const MEMORY_ENV: &str = "FASTGATE_LEASE_MEMORY";

/// The variable that names the lease one native test case runs under.
pub const CASE_LEASE_ENV: &str = "FASTGATE_LEASE_CASE";

/// Build-tool variables supplied with the verified width unless a command config overrides one.
pub const TOOL_WIDTH_ENV_NAMES: [&str; 4] = [
    "CARGO_BUILD_JOBS",
    "RUST_TEST_THREADS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "CTEST_PARALLEL_LEVEL",
];

/// Every variable supplied by a verified lease. The slots binding is optional.
pub const LEASE_ENV_NAMES: [&str; 8] = {
    let [cargo, rust, cmake, ctest] = TOOL_WIDTH_ENV_NAMES;
    [
        LEASE_ENV,
        THREADS_ENV,
        MEMORY_ENV,
        cargo,
        rust,
        cmake,
        ctest,
        SLOTS_ENV,
    ]
};

// Where fastgate keeps its files and how it is configured.

/// The folder fastgate keeps its files in, when not the default.
pub const HOME_ENV: &str = "FASTGATE_HOME";

/// The project config file, as `--config` names it.
pub const CONFIG_ENV: &str = "FASTGATE_CONFIG";

/// The machine settings folder, as `--config-dir` names it.
pub const CONFIG_DIR_ENV: &str = "FASTGATE_CONFIG_DIR";

/// The default tier, as `--tier` sets it.
pub const TIER_ENV: &str = "FASTGATE_TIER";

/// The default budget, as `--budget` sets it.
pub const BUDGET_ENV: &str = "FASTGATE_BUDGET";

/// A removed setting, still named so a config diagnostic can say it no longer works.
pub const RETIRED_SEED_ENV: &str = "FASTGATE_SEED_BUILDS";

/// Set to `1` to give a process a queue of its own instead of the account's.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

/// An existing tmpfs folder RAM builds may use.
pub const TMPFS_DIR_ENV: &str = "FASTGATE_TMPFS_DIR";

/// Set to keep bare `fastgate` from opening the terminal view.
pub const NO_TUI_ENV: &str = "FASTGATE_NO_TUI";

// What a run gives its commands.

/// The memory guard: `required`, or `off` on a machine with no user systemd.
pub const GUARD_ENV: &str = "FASTGATE_GUARD";

/// The systemd slice a run's targets go under.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

/// The JUnit file a command target writes its results to.
pub const JUNIT_ENV: &str = "FASTGATE_JUNIT";

/// The private folder a command target may write in.
pub const RUN_DIR_ENV: &str = "FASTGATE_RUN_DIR";

/// Installed modules, space-separated, that the pytest parent imports first.
pub const PYTEST_PRELOAD_ENV: &str = "FASTGATE_PYTEST_PRELOAD";

/// The start of the variables a native case carries through its launcher.
pub const NATIVE_CASE_ENV_PREFIX: &str = "FASTGATE_NATIVE_CASE_ENV_";

// The test database broker.

/// The broker run's ID, in a copy's ownership marker.
pub const DB_RUN_ENV: &str = "FASTGATE_DB_RUN";

/// The file that describes a borrower's broker run.
pub const DB_RUN_FILE_ENV: &str = "FASTGATE_DB_RUN_FILE";

/// The broker's control socket.
pub const DB_CONTROL_SOCKET_ENV: &str = "FASTGATE_DB_CONTROL_SOCKET";

/// The URLs a run's workers may borrow.
pub const DB_WORKER_URLS_ENV: &str = "FASTGATE_DB_WORKER_URLS";

/// The setup file a session's copies are built from.
pub const DB_SETUP_FILE_ENV: &str = "FASTGATE_DB_SETUP_FILE";

/// The copy a wrapped command borrowed.
pub const DB_COPY_ENV: &str = "FASTGATE_DB_COPY";

/// The test case a hook runs for.
pub const DB_CASE_ENV: &str = "FASTGATE_DB_CASE";

/// The process ID of the wrapper a hook runs under.
pub const DB_WRAPPER_PID_ENV: &str = "FASTGATE_DB_WRAPPER_PID";

/// Which hook runs.
pub const DB_HOOK_ENV: &str = "FASTGATE_DB_HOOK";

/// A hook's database URL.
pub const DB_URL_ENV: &str = "FASTGATE_DB_URL";

/// Every URL a hook may use, space-separated.
pub const DB_URLS_ENV: &str = "FASTGATE_DB_URLS";

/// A hook's server URL without a database.
pub const DB_BASE_URL_ENV: &str = "FASTGATE_DB_BASE_URL";

/// A hook's database name.
pub const DB_NAME_ENV: &str = "FASTGATE_DB_NAME";

/// A hook's schemas, space-separated.
pub const DB_SCHEMAS_ENV: &str = "FASTGATE_DB_SCHEMAS";

/// Every fastgate variable above, for a check that all are distinct and share [`PREFIX`].
pub const ALL: [&str; 34] = [
    LEASE_ENV,
    SLOTS_ENV,
    THREADS_ENV,
    MEMORY_ENV,
    CASE_LEASE_ENV,
    HOME_ENV,
    CONFIG_ENV,
    CONFIG_DIR_ENV,
    TIER_ENV,
    BUDGET_ENV,
    RETIRED_SEED_ENV,
    PRIVATE_QUEUE_ENV,
    TMPFS_DIR_ENV,
    NO_TUI_ENV,
    GUARD_ENV,
    SLICE_ENV,
    JUNIT_ENV,
    RUN_DIR_ENV,
    PYTEST_PRELOAD_ENV,
    NATIVE_CASE_ENV_PREFIX,
    DB_RUN_ENV,
    DB_RUN_FILE_ENV,
    DB_CONTROL_SOCKET_ENV,
    DB_WORKER_URLS_ENV,
    DB_SETUP_FILE_ENV,
    DB_COPY_ENV,
    DB_CASE_ENV,
    DB_WRAPPER_PID_ENV,
    DB_HOOK_ENV,
    DB_URL_ENV,
    DB_URLS_ENV,
    DB_BASE_URL_ENV,
    DB_NAME_ENV,
    DB_SCHEMAS_ENV,
];

// The host's own variables a workload keeps.

/// The host variables an isolated workload environment keeps from fastgate's own, beside those a
/// language adds. Windows also keeps `SYSTEMROOT`, without which its system libraries fail to load.
pub fn carried_names() -> &'static [&'static str] {
    const UNIX: &[&str] = &["JAVA_HOME", "LANG", "LC_ALL", "LC_CTYPE"];
    const WINDOWS: &[&str] = &["JAVA_HOME", "LANG", "LC_ALL", "LC_CTYPE", "SYSTEMROOT"];
    if cfg!(windows) { WINDOWS } else { UNIX }
}

/// A variable name in the one spelling the platform compares: Windows reads names without regard
/// to case, so they are kept in upper case there; elsewhere a name is kept as written.
pub fn fold_name(name: String) -> String {
    fold_name_on(name, cfg!(windows))
}

fn fold_name_on(name: String, windows: bool) -> String {
    if windows {
        name.to_ascii_uppercase()
    } else {
        name
    }
}

/// The search path a Unix workload gets when neither its configuration nor fastgate names one.
/// Windows has no fixed default, so there the search path must come from somewhere.
pub fn default_path() -> Option<std::ffi::OsString> {
    cfg!(unix).then(|| "/usr/local/bin:/usr/bin:/bin".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_fastgate_name_is_distinct_and_shares_the_prefix() {
        let names: BTreeSet<&str> = ALL.into_iter().collect();
        assert_eq!(names.len(), ALL.len());
        assert!(names.iter().all(|name| name.starts_with(PREFIX)));
    }

    #[test]
    fn the_lease_list_holds_the_lease_names_and_the_tool_widths() {
        assert_eq!(LEASE_ENV_NAMES[..3], [LEASE_ENV, THREADS_ENV, MEMORY_ENV]);
        assert_eq!(LEASE_ENV_NAMES[3..7], TOOL_WIDTH_ENV_NAMES);
        assert_eq!(LEASE_ENV_NAMES[7], SLOTS_ENV);
    }

    #[test]
    fn a_name_is_folded_to_upper_case_only_where_case_is_ignored() {
        assert_eq!(fold_name_on("Path".into(), true), "PATH");
        assert_eq!(fold_name_on("Path".into(), false), "Path");
    }

    #[test]
    fn the_carried_names_are_the_locale_and_java_and_windows_adds_its_system_root() {
        let names = carried_names();
        assert_eq!(names[..4], ["JAVA_HOME", "LANG", "LC_ALL", "LC_CTYPE"]);
        assert_eq!(names.contains(&"SYSTEMROOT"), cfg!(windows));
        assert_eq!(default_path().is_some(), cfg!(unix));
    }
}
