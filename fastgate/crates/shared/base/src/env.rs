//! The environment variables fastgate reads or sets, named once so every crate spells them the same.
//! A name a user, a child process or a second crate sees belongs here; a private handoff between
//! two places in one crate stays beside its code.

use std::collections::BTreeMap;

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

/// The variable that names the file a test tool's own sequencer reads to start the test files
/// nearest the run's change first.
pub const NEAR_ENV: &str = "FASTGATE_NEAR";

/// The workers that pytest-xdist starts for `-n auto` and `-n logical`. Without it, xdist counts the
/// machine's cores.
pub const PYTEST_WORKERS_ENV: &str = "PYTEST_XDIST_AUTO_NUM_WORKERS";

/// Variables of tools supplied with the verified width unless a command config overrides one.
pub const TOOL_WIDTH_ENV_NAMES: [&str; 5] = [
    "CARGO_BUILD_JOBS",
    "RUST_TEST_THREADS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "CTEST_PARALLEL_LEVEL",
    PYTEST_WORKERS_ENV,
];

/// Internal control variable active while a queue lease owns `TMPDIR`.
pub const TEMP_CONTROL_ENV: &str = "FG_TEMP_CONTROL";

/// Variables that keep rustup and mise from installing a toolchain a command starts on, or a tool
/// it only asks about. Each one fastgate starts through either proxy carries them, so a pinned
/// toolchain that is not installed fails with the proxy's own cause and nothing is downloaded.
/// Cargo passes them on to everything it starts for a Rust target, such as build scripts, rustdoc
/// and doctests, with these values in strict mode too, whatever the caller's shell set.
pub const ASK_ONLY: [(&str, &str); 3] = [
    ("MISE_AUTO_INSTALL", "0"),
    ("MISE_NOT_FOUND_AUTO_INSTALL", "0"),
    ("RUSTUP_AUTO_INSTALL", "0"),
];

/// Per-start shell and systemd variables removed by the startup guard.
pub const LAUNCHER_STRIPPED_NAMES: [&str; 4] = ["INVOCATION_ID", "PWD", "OLDPWD", "SHLVL"];

/// Exact variable names that `[cache] pass-env` must refuse beside every `FASTGATE_*` name:
/// the shell, systemd or fastgate itself sets or omits each per start, so the pass key does not
/// hold an inherited value for them.
pub const PASS_ENV_RESERVED: [&str; 12] = {
    let [inv, pwd, oldpwd, shlvl] = LAUNCHER_STRIPPED_NAMES;
    let [cargo, rust, cmake, ctest, pytest] = TOOL_WIDTH_ENV_NAMES;
    [
        "_",
        oldpwd,
        pwd,
        shlvl,
        inv,
        TEMP_CONTROL_ENV,
        "TMPDIR",
        cargo,
        rust,
        cmake,
        ctest,
        pytest,
    ]
};

/// Every variable supplied by a verified lease. The slots binding is optional.
pub const LEASE_ENV_NAMES: [&str; 9] = {
    let [cargo, rust, cmake, ctest, pytest] = TOOL_WIDTH_ENV_NAMES;
    [
        LEASE_ENV,
        THREADS_ENV,
        MEMORY_ENV,
        cargo,
        rust,
        cmake,
        ctest,
        pytest,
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

/// The older name of [`CASE_LIMIT_ENV`].
pub const BUDGET_ENV: &str = "FASTGATE_BUDGET";

/// The limit of one test, as `--case-limit` sets it.
pub const CASE_LIMIT_ENV: &str = "FASTGATE_CASE_LIMIT";

/// The limit of one check, as `--limit` sets it.
pub const LIMIT_ENV: &str = "FASTGATE_LIMIT";

/// The older name of [`LIMIT_ENV`].
pub const TIMEOUT_ENV: &str = "FASTGATE_TIMEOUT";

/// A removed setting, still named so a config diagnostic can say it no longer works.
pub const RETIRED_SEED_ENV: &str = "FASTGATE_SEED_BUILDS";

/// Set to `1` to give a process a queue of its own instead of the account's.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

/// An existing tmpfs folder RAM builds may use.
pub const TMPFS_DIR_ENV: &str = "FASTGATE_TMPFS_DIR";

/// Set to keep bare `fastgate` from opening the terminal view.
pub const NO_TUI_ENV: &str = "FASTGATE_NO_TUI";

/// Where a person was in the live view, from the view that started this one in its stead. No other
/// program gets it: [`crate::launch`] takes it out of whatever the view starts.
pub const VIEW_ENV: &str = "FASTGATE_VIEW";

/// A folder or an address laid out as GitHub's releases, where updates come from instead.
pub const RELEASES_ENV: &str = "FASTGATE_RELEASES";

/// An address laid out as OSV's, where the lists of known vulnerabilities come from instead.
pub const ADVISORIES_ENV: &str = "FASTGATE_ADVISORIES";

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

/// Linux start ticks of the copy's original owner, paired with its PID in both hooks.
pub const DB_WRAPPER_BIRTH_ENV: &str = "FASTGATE_DB_WRAPPER_BIRTH";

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

/// The folders of the packages whose doctests one Cargo call runs, one in each line. A fastgate that
/// Cargo starts with it stands in for rustdoc.
pub const DOCTEST_PACKAGES_ENV: &str = "FASTGATE_DOCTEST_PACKAGES";

/// The link that Clippy's driver runs through. A fastgate that Clippy's front end starts with it
/// stands in for Cargo.
pub const CLIPPY_DRIVER_ENV: &str = "FASTGATE_CLIPPY_DRIVER";

/// Every fastgate variable above, for a check that all are distinct and share [`PREFIX`].
pub const ALL: [&str; 43] = [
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
    CASE_LIMIT_ENV,
    LIMIT_ENV,
    TIMEOUT_ENV,
    RETIRED_SEED_ENV,
    PRIVATE_QUEUE_ENV,
    TMPFS_DIR_ENV,
    NO_TUI_ENV,
    VIEW_ENV,
    RELEASES_ENV,
    ADVISORIES_ENV,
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
    DB_WRAPPER_BIRTH_ENV,
    DB_HOOK_ENV,
    DB_URL_ENV,
    DB_URLS_ENV,
    DB_BASE_URL_ENV,
    DB_NAME_ENV,
    DB_SCHEMAS_ENV,
    DOCTEST_PACKAGES_ENV,
    CLIPPY_DRIVER_ENV,
];

/// Whether this platform reads a variable's name without regard to case, as Windows does. Code
/// that may not fork on the platform passes it to [`lookup_on`], so one test there can drive both.
pub const NAMES_FOLD_CASE: bool = cfg!(windows);

/// A variable name in the one spelling the platform compares: Windows reads names without regard
/// to case, so they are kept in upper case there; elsewhere a name is kept as written.
pub fn fold_name(name: String) -> String {
    fold_name_on(name, NAMES_FOLD_CASE)
}

/// [`fold_name`] as Windows folds a name when `windows` is set, so a test on any host can build the
/// map Windows would hold.
pub fn fold_name_on(name: String, windows: bool) -> String {
    if windows {
        name.to_ascii_uppercase()
    } else {
        name
    }
}

/// The value of the variable `name` in `env`, its names compared as the platform compares them.
/// Windows reads a name without regard to case, so there `AfterMicrosoftNETSdkTargets` finds the
/// value of a map that [`fold_name`] folded, or of one spelled as a user wrote it; elsewhere only
/// the exact name does. The exact name wins when both are present.
pub fn lookup<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    lookup_on(env, name, NAMES_FOLD_CASE)
}

/// [`lookup`] with names compared as Windows compares them when `windows` is set, so a test on any
/// host can read a map the way Windows does.
pub fn lookup_on<'a>(
    env: &'a BTreeMap<String, String>,
    name: &str,
    windows: bool,
) -> Option<&'a str> {
    let any_case = || {
        let mut same = env
            .iter()
            .filter(|(held, _)| held.eq_ignore_ascii_case(name));
        same.next().map(|(_, value)| value)
    };
    let found = env.get(name).or_else(|| windows.then(any_case).flatten());
    found.map(String::as_str)
}

/// The search path a Unix workload gets when neither its configuration nor fastgate names one.
/// Windows has no fixed default, so there the search path must come from somewhere.
pub fn default_path() -> Option<std::ffi::OsString> {
    cfg!(unix).then(|| "/usr/local/bin:/usr/bin:/bin".into())
}

/// Encodes `TERM` and `COLORTERM` into one argument value for fastgate's self-restart, returning
/// `None` when neither is set.
pub fn encode_display_term(term: Option<&str>, colorterm: Option<&str>) -> Option<String> {
    if term.is_none() && colorterm.is_none() {
        return None;
    }
    let clean = |s: Option<&str>| s.unwrap_or_default().replace(['\x1f', '\0'], "");
    Some(format!("{}\x1f{}", clean(term), clean(colorterm)))
}

/// Decodes a display-term handoff value back into `(TERM, COLORTERM)`.
pub fn decode_display_term(raw: &str) -> (String, String) {
    match raw.split_once('\x1f') {
        Some((term, colorterm)) => (term.to_owned(), colorterm.to_owned()),
        None => (raw.to_owned(), String::new()),
    }
}

static DISPLAY_TERM: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

/// Records `(TERM, COLORTERM)` handed through fastgate's self-restart arguments before
/// [`display_term`] is read. Later calls have no effect.
pub fn set_display_term(term: String, colorterm: String) {
    let _ = DISPLAY_TERM.set((term, colorterm));
}

/// Reads `(TERM, COLORTERM)` once for fastgate's own terminal display, using the values handed
/// across a self-restart when present, else the process's `TERM` and `COLORTERM`.
pub fn display_term() -> (&'static str, &'static str) {
    let (term, colorterm) = DISPLAY_TERM.get_or_init(|| {
        (
            std::env::var("TERM").unwrap_or_default(),
            std::env::var("COLORTERM").unwrap_or_default(),
        )
    });
    (term.as_str(), colorterm.as_str())
}

/// The fixed locale fastgate installs before keying or running tests on Unix hosts. Probes once
/// when needed and picks the first available of `C.UTF-8`, `en_US.UTF-8`, and `C`. Processes that
/// already inherit the chosen locale skip the probe. Windows uses code pages rather than POSIX
/// `LC_ALL`, so it leaves the inherited locale untouched.
pub fn fixed_locale() -> Option<&'static str> {
    #[cfg(unix)]
    {
        static LOCALE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        Some(*LOCALE.get_or_init(probe_fixed_locale))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
fn probe_fixed_locale() -> &'static str {
    let current = std::env::var("LC_ALL").ok();
    let leased = std::env::var_os(LEASE_ENV).is_some();
    let macos_has_c_utf8 =
        cfg!(target_os = "macos") && std::path::Path::new("/usr/share/locale/C.UTF-8").exists();
    if let Some(kept) = inherited_fixed_locale(
        current.as_deref(),
        leased,
        cfg!(target_os = "macos"),
        macos_has_c_utf8,
    ) {
        return kept;
    }
    let run = |program: &str| {
        let mut command = std::process::Command::new(program);
        command.arg("-a").env("LC_ALL", "C");
        crate::started::asking(|| crate::launch::output(&mut command))
    };
    let output = match run("locale") {
        Ok(out) => Ok(out),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => run("/usr/bin/locale"),
        Err(err) => Err(err),
    };
    let Ok(output) = output else {
        return "C";
    };
    if !output.status.success() {
        return "C";
    }
    select_fixed_locale(&String::from_utf8_lossy(&output.stdout))
}

/// Reuses an inherited `LC_ALL` without spawning `locale -a` when it already names the locale
/// fastgate would pick: `C.UTF-8` is always top priority, leased coordinator/worker processes
/// inherit whatever the starter selected, and macOS hosts without `C.UTF-8` select `en_US.UTF-8`.
#[cfg(any(unix, test))]
fn inherited_fixed_locale(
    lc_all: Option<&str>,
    leased: bool,
    macos: bool,
    macos_has_c_utf8: bool,
) -> Option<&'static str> {
    match lc_all {
        Some("C.UTF-8") => Some("C.UTF-8"),
        Some("en_US.UTF-8") if leased || (macos && !macos_has_c_utf8) => Some("en_US.UTF-8"),
        Some("C") if leased => Some("C"),
        _ => None,
    }
}

#[cfg(any(unix, test))]
fn select_fixed_locale(available: &str) -> &'static str {
    let mut has_en_us_utf8 = false;
    for line in available.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("C.UTF-8") || trimmed.eq_ignore_ascii_case("C.utf8") {
            return "C.UTF-8";
        }
        if trimmed.eq_ignore_ascii_case("en_US.UTF-8") || trimmed.eq_ignore_ascii_case("en_US.utf8")
        {
            has_en_us_utf8 = true;
        }
    }
    if has_en_us_utf8 { "en_US.UTF-8" } else { "C" }
}

/// Whether `name` is a POSIX locale environment variable (`LANG`, `LANGUAGE`, or `LC_*`).
pub fn is_locale_name(name: &str) -> bool {
    matches!(name, "LANG" | "LANGUAGE") || name.starts_with("LC_")
}

const WINDOWS_EXTRA: &[&str] = &[
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "USERPROFILE",
    "COMSPEC",
    "PATHEXT",
];

/// Whether `name` belongs to the built-in tool list that strict environment mode forwards to tests
/// beside declared `env`, `pass-env`, and language-specific variables.
pub fn is_strict_tool_name(name: &str) -> bool {
    const COMMON: &[&str] = &[
        "PATH",
        "HOME",
        "TMPDIR",
        "LC_ALL",
        "CARGO",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "RUSTC",
        "RUSTDOC",
        "RUSTFLAGS",
        "RUSTDOCFLAGS",
        "RUST_TEST_THREADS",
        "RUST_BACKTRACE",
        "RUST_LIB_BACKTRACE",
        "CC",
        "CXX",
        "AR",
        "LD",
        "CFLAGS",
        "CXXFLAGS",
        "CPPFLAGS",
        "LDFLAGS",
        "PKG_CONFIG",
        "PKG_CONFIG_PATH",
        "PKG_CONFIG_LIBDIR",
        "PKG_CONFIG_SYSROOT_DIR",
        "CMAKE_BUILD_PARALLEL_LEVEL",
        "CTEST_PARALLEL_LEVEL",
        PYTEST_WORKERS_ENV,
    ];
    const CARGO_EXCLUDED_PREFIXES: &[&str] = &["CARGO_BIN_EXE_", "CARGO_PKG_", "CARGO_MANIFEST_"];
    const CARGO_EXCLUDED_EXACT: &[&str] = &[
        "CARGO_CRATE_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_TARGET_TMPDIR",
    ];
    if COMMON.contains(&name) {
        return true;
    }
    if cfg!(windows) && WINDOWS_EXTRA.contains(&name) {
        return true;
    }
    if fixed_locale().is_none() && is_locale_name(name) {
        return true;
    }
    if name.starts_with("CARGO_") {
        return !CARGO_EXCLUDED_EXACT.contains(&name)
            && !CARGO_EXCLUDED_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix));
    }
    name.starts_with("RUSTUP_") || name.starts_with("RUSTC_") || name.starts_with("RUSTDOC_")
}

#[cfg(test)]
mod tests;

mod connection;
pub use connection::{database_url_name, has_postgres_url, keyword_dsn, leads_to_database};
mod launch;
pub use launch::{LaunchEnv, Recorded};
mod worker_urls;
pub use worker_urls::{resource_output_name, worker_database_env_error, worker_urls_name};
