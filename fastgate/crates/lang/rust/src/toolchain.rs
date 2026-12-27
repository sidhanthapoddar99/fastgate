//! The Rust toolchain: which one a project pins, where Cargo and rustup keep theirs, and what a
//! compiler says of itself.

use crate::cargo_files::{CONFIG_FOLDER, config_base};
use fastgate_base::toolchain_files;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

mod asked;
mod launch;
pub use asked::{Answer, Known, know, known};
pub(crate) use asked::{Get, ask, beside_rustup, chooses_compiler, lacks, would_install};
pub(crate) use launch::{Launch, launch};

/// Cargo treats an empty CARGO_HOME as unset and resolves a relative value from its cwd.
pub fn home(cwd: &Path, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("CARGO_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| user_home(get).map(|home| cwd.join(home).join(CONFIG_FOLDER)))
}

fn user_home(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    get(home).filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// The system that rustup puts after a channel's name for a toolchain of this machine.
fn system() -> String {
    let system = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        _ if cfg!(target_env = "musl") => "unknown-linux-musl",
        _ => "unknown-linux-gnu",
    };
    format!("{}-{system}", std::env::consts::ARCH)
}

/// The file name of the program `name` on this system, such as `rustc.exe` on Windows.
pub(crate) fn program_file(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The channel the toolchain file that counts for `cwd` names, read as rustup reads it: the file is
/// the first of [`toolchain_files::places`] that is there, and the one without `.toml` holds either
/// a single line, which is the channel alone, or TOML.
pub fn pin(cwd: &Path) -> Option<String> {
    let path = toolchain_files::places(cwd).find(|path| path.exists())?;
    let text = crate::inputs::text(&path).ok()??;
    let channel = if path.extension().is_none() && text.lines().count() == 1 {
        text.trim().to_owned()
    } else {
        let doc = toml::from_str::<toml::Value>(&text).ok()?;
        doc.get("toolchain")?.get("channel")?.as_str()?.to_owned()
    };
    let named = |b: u8| b.is_ascii_alphanumeric() || b".-_".contains(&b);
    (!channel.is_empty() && channel.bytes().all(named)).then_some(channel)
}

/// What the compiler that a Cargo in `cwd` starts says of itself, with the variables in `set` over
/// this process's own. The compiler is asked, because a variable, an override of rustup's, a Cargo
/// config and a version manager's shim can each choose another than the toolchain file does.
pub(crate) fn compiler(cwd: &Path, set: &BTreeMap<String, String>) -> Option<String> {
    ask_compiler(cwd, set).version()
}

/// As [`compiler`], for a caller that must know why there is no answer.
pub fn ask_compiler(cwd: &Path, set: &BTreeMap<String, String>) -> Answer {
    let get = over_own(set);
    let given: Vec<_> = set.clone().into_iter().collect();
    asked::ask_of_cargo(cwd, &cargo_programs(cwd, &get).rustc, &get, &given)
}

/// Whether the compiler that a Cargo in `cwd` starts with the variables in `set` is one of rustup's
/// own programs.
pub(crate) fn starts_rustup(cwd: &Path, set: &BTreeMap<String, String>) -> bool {
    let get = over_own(set);
    asked::starts_rustup(cwd, &cargo_programs(cwd, &get).rustc, &get)
}

/// The variables in `set` over this process's own.
fn over_own(set: &BTreeMap<String, String>) -> impl Fn(&str) -> Option<OsString> {
    |name| {
        let own = fastgate_base::env::lookup(set, name).map(OsString::from);
        own.or_else(|| std::env::var_os(name))
    }
}

/// The channel that the toolchain file for `cwd` pins and the release that `compiler` says it is, when
/// they differ. A file that names no release, such as one that says `stable`, pins none.
pub fn off_pin(cwd: &Path, compiler: &str) -> Option<(String, String)> {
    let pinned = pin(cwd).filter(|channel| names_a_release(channel))?;
    let release = release(compiler)?;
    (!is_channel(&pinned, compiler)).then_some((pinned, release))
}

/// Whether `channel` always names the same compiler: a release, or a channel of one day.
pub fn names_a_release(channel: &str) -> bool {
    channel.starts_with(|c: char| c.is_ascii_digit()) || names_a_day(channel)
}

/// Whether `channel` is the one of a day, such as `nightly-2026-12-01`.
fn names_a_day(channel: &str) -> bool {
    let year = |part: &str| part.len() == 4 && part.bytes().all(|b| b.is_ascii_digit());
    channel.split('-').nth(1).is_some_and(year)
}

/// Whether the compiler that says `said` is the one that `channel`, which names a release, means. A
/// compiler does not say which day's channel it came in, so for one of those the toolchain that
/// rustup installed under that name is asked; while there is none, no compiler is it.
pub(crate) fn is_channel(channel: &str, said: &str) -> bool {
    if !channel.starts_with(|c: char| c.is_ascii_digit()) {
        let own = installed(channel).and_then(|at| {
            let rustc = at.join("bin/rustc");
            ask(&at, rustc.as_os_str(), &[]).version()
        });
        return own.as_deref() == Some(said);
    }
    // A channel can leave out the patch, and can name the host after the release.
    let holds = |whole: &str, part: &str, then: char| {
        let rest = whole.strip_prefix(part);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(then))
    };
    said_line(said, "release: ")
        .is_some_and(|release| holds(release, channel, '.') || holds(channel, release, '-'))
}

/// The release that a compiler says it is, with its day when it is no plain release.
pub(crate) fn release(said: &str) -> Option<String> {
    let release = said_line(said, "release: ")?;
    Some(match said_line(said, "commit-date: ") {
        Some(day) if release.contains('-') => format!("{release} of {day}"),
        _ => release.to_owned(),
    })
}

fn said_line<'a>(said: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = said.lines();
    lines
        .find_map(|line| line.strip_prefix(name))
        .map(str::trim)
}

fn rustup_home() -> Option<PathBuf> {
    home_of_rustup(&|name| std::env::var_os(name))
}

/// Rustup's home with the variables `get`.
fn home_of_rustup(get: &Get<'_>) -> Option<PathBuf> {
    let set = get("RUSTUP_HOME").filter(|path| !path.is_empty());
    set.map(PathBuf::from)
        .or_else(|| user_home(get).map(|home| home.join(".rustup")))
}

/// The folder of the installed toolchain that rustup means by `channel` on this machine: of that
/// very name, or with this machine's system after it.
pub(crate) fn installed(channel: &str) -> Option<PathBuf> {
    let toolchains = rustup_home()?.join("toolchains");
    let named = format!("{channel}-{}", system());
    let mut folders = [channel, named.as_str()]
        .map(|name| toolchains.join(name))
        .into_iter();
    folders.find(|folder| folder.join("bin").is_dir())
}

/// Resolved compiler version and active wrapper identities for a Cargo build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompilerStamp {
    /// `rustc -vV` stdout from the compiler Cargo actually invokes.
    pub version: Option<String>,
    /// Canonical path + file identity of each copy of the active `rustc-wrapper` /
    /// `rustc-workspace-wrapper` that Cargo may start, empty when no wrapper is active. `None` when
    /// they cannot be named, as when a wrapper is a bare name that a relative entry of `PATH` finds:
    /// Cargo starts it from the target's folder and from the workspace's, so no one file is the one
    /// that compiles, and nothing that rests on the wrapper may be trusted.
    pub wrappers: Option<String>,
}

/// Resolves Cargo's effective compiler and active wrappers.
///
/// Reuses `known_version` when the verdict cache already asked the exact same compiler.
pub(crate) fn resolve_cargo_compiler(
    cwd: &Path,
    get: impl Fn(&str) -> Option<OsString>,
    extra_env: &[(String, String)],
    known_version: Option<&str>,
) -> CompilerStamp {
    let programs = cargo_programs(cwd, &get);
    let named = [
        ("w", programs.wrapper.as_deref()),
        ("ww", programs.workspace_wrapper.as_deref()),
    ];
    let wrappers = format_wrappers(cwd, &get, named);
    let version = match known_version {
        Some(known) if !programs.rustc_from_config => Some(known.to_owned()),
        _ => asked::ask_of_cargo(cwd, &programs.rustc, &get, extra_env).version(),
    };
    CompilerStamp { version, wrappers }
}

/// The programs that Cargo compiles with, by name or path: the compiler (`RUSTC`,
/// `CARGO_BUILD_RUSTC`, `build.rustc` in Cargo's config merge order, else `rustc` on PATH) and the
/// active wrappers (`RUSTC_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER`, `build.rustc-wrapper`, and the
/// workspace wrapper).
struct Programs {
    rustc: String,
    rustc_from_config: bool,
    wrapper: Option<String>,
    workspace_wrapper: Option<String>,
}

fn cargo_programs(cwd: &Path, get: &Get<'_>) -> Programs {
    let mut cfg_rustc: Option<String> = None;
    let mut cfg_wrapper: Option<String> = None;
    let mut cfg_ws_wrapper: Option<String> = None;
    let mut sources = crate::inputs::cargo::Sources::default();
    let _ = sources.collect(cwd, get, |path, doc| {
        let base = config_base(path).unwrap_or(cwd);
        if let Some(build) = doc.get("build").and_then(toml::Value::as_table) {
            if let Some(val) = build.get("rustc").and_then(toml::Value::as_str) {
                cfg_rustc = Some(resolve_config_prog(base, val));
            }
            if let Some(val) = build.get("rustc-wrapper").and_then(toml::Value::as_str) {
                cfg_wrapper = Some(resolve_config_prog(base, val));
            }
            if let Some(val) = build
                .get("rustc-workspace-wrapper")
                .and_then(toml::Value::as_str)
            {
                cfg_ws_wrapper = Some(resolve_config_prog(base, val));
            }
        }
        Ok(())
    });

    let env_non_empty = |name: &str| {
        get(name)
            .and_then(|v| v.into_string().ok())
            .filter(|s| !s.is_empty())
    };
    let env_opt = |name: &str| get(name).and_then(|v| v.into_string().ok());

    let rustc_from_env = env_non_empty("RUSTC").or_else(|| env_non_empty("CARGO_BUILD_RUSTC"));
    let cfg_rustc = cfg_rustc.filter(|s| !s.is_empty());
    let rustc_from_config = rustc_from_env.is_none() && cfg_rustc.is_some();
    let rustc = rustc_from_env.or(cfg_rustc);

    let wrapper = env_opt("RUSTC_WRAPPER")
        .or_else(|| env_opt("CARGO_BUILD_RUSTC_WRAPPER"))
        .or(cfg_wrapper)
        .filter(|s| !s.is_empty());
    let workspace_wrapper = env_opt("RUSTC_WORKSPACE_WRAPPER")
        .or_else(|| env_opt("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"))
        .or(cfg_ws_wrapper)
        .filter(|s| !s.is_empty());

    Programs {
        rustc: rustc.unwrap_or_else(|| "rustc".to_owned()),
        rustc_from_config,
        wrapper,
        workspace_wrapper,
    }
}

pub(crate) fn cargo_rustc(cwd: &Path, get: &Get<'_>) -> String {
    cargo_programs(cwd, get).rustc
}

pub(crate) fn resolve_config_prog(base: &Path, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let has_sep = value.contains('/') || (cfg!(windows) && value.contains('\\'));
    if has_sep && !Path::new(value).is_absolute() {
        base.join(value).to_string_lossy().into_owned()
    } else {
        value.to_owned()
    }
}

/// The stamps of the wrappers `named`, each by its tag, with `None` for one that is not set, as
/// Cargo finds them from `cwd` with the variables `get`. `None` when a wrapper names no one file.
fn format_wrappers(
    cwd: &Path,
    get: &dyn Fn(&str) -> Option<OsString>,
    named: [(&str, Option<&str>); 2],
) -> Option<String> {
    let path_env = get("PATH").unwrap_or_default();
    let cargo_home = home(cwd, get);
    let mut parts = Vec::new();
    for (tag, prog) in named {
        let Some(prog) = prog else {
            continue;
        };
        if !prog.contains(std::path::is_separator)
            && fastgate_base::executable::relative_entry(&path_env)
        {
            return None;
        }
        parts.push(stamp_wrapper(
            tag,
            cwd,
            &path_env,
            prog,
            cargo_home.as_deref(),
        ));
    }
    Some(parts.join(";"))
}

/// Where the program `name` that a Cargo setting or variable names may be found, searching `search`
/// from `cwd`, with `None` for no program: the first candidate the system can start, because a
/// Unix search passes over a file without an execute bit. Windows has no such bit, and the shared
/// check there accepts only `.exe`, while a setting can name a file with another extension, so any
/// file counts there: a key then holds more files, never fewer.
///
/// Rustup's `cargo` puts `<cargo_home>/bin` first on the search path of each program Cargo starts,
/// unless the path holds it already or cannot hold it, so the copy found that way may run instead.
/// It comes second, when it is another one.
pub(crate) fn program_paths(
    cwd: &Path,
    search: &std::ffi::OsStr,
    name: &str,
    cargo_home: Option<&Path>,
) -> Vec<Option<PathBuf>> {
    let startable = |path: &PathBuf| match cfg!(unix) {
        true => fastgate_base::executable::is_executable(path),
        false => path.is_file(),
    };
    let first = |search: &std::ffi::OsStr| {
        fastgate_base::executable::candidates(cwd, search, name).find(startable)
    };
    let mut places = vec![first(search)];
    let entries = |bin: PathBuf| std::iter::once(bin).chain(std::env::split_paths(search));
    let proxied = cargo_home.and_then(|home| std::env::join_paths(entries(home.join("bin"))).ok());
    if let Some(place) = proxied.map(|proxied| first(&proxied))
        && !places.contains(&place)
    {
        places.push(place);
    }
    places
}

/// The stamp of each copy of the wrapper `prog` that Cargo may start.
fn stamp_wrapper(
    tag: &str,
    cwd: &Path,
    path_env: &std::ffi::OsStr,
    prog: &str,
    cargo_home: Option<&Path>,
) -> String {
    let places = program_paths(cwd, path_env, prog, cargo_home).into_iter();
    let stamps: Vec<String> = places.map(|place| stamp_copy(tag, prog, place)).collect();
    stamps.join(";")
}

fn stamp_copy(tag: &str, prog: &str, place: Option<PathBuf>) -> String {
    let Some(path) = place else {
        return format!("{tag}={prog}|missing");
    };
    let canon = fastgate_base::path::canonical(&path).unwrap_or(path);
    let Ok(meta) = std::fs::metadata(&canon) else {
        return format!("{tag}={}|unreadable", canon.display());
    };
    let Ok(id) = fastgate_base::fs::inspect::Identity::from_path(&canon, &meta) else {
        return format!("{tag}={}|unreadable", canon.display());
    };
    let (ms, mn) = id.modified();
    let (cs, cn) = id.changed().unwrap_or((0, 0));
    format!(
        "{tag}={}|{}|{}|{}|{ms}.{mn}|{cs}.{cn}|{}",
        canon.display(),
        id.device(),
        id.inode(),
        id.size(),
        id.mode(),
    )
}

/// Turns this process, which stood in for a tool, into the tool. It comes back only with an error.
#[cfg(unix)]
pub(crate) fn become_it(tool: &mut Command) -> std::io::Error {
    fastgate_base::launch::replace(tool)
}

/// Windows cannot replace a running program, so the tool runs as a child and its code is passed on.
#[cfg(not(unix))]
pub(crate) fn become_it(tool: &mut Command) -> std::io::Error {
    match fastgate_base::launch::status(tool) {
        Ok(ended) => std::process::exit(ended.code().unwrap_or(1)),
        Err(why) => why,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rustup's `cargo` puts `<cargo home>/bin` first on the search path of the wrapper Cargo
    /// starts, so the stamp changes with the copy there too. The cargo home here is the one under
    /// `HOME`, because `CARGO_HOME` is not set.
    #[cfg(unix)]
    #[test]
    fn a_wrapper_in_the_cargo_home_is_stamped_beside_the_one_on_the_search_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let home_copy = root.join("home/.cargo/bin/testwrap");
        for program in [root.join("tools/testwrap"), home_copy.clone()] {
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(&program, "#!/bin/sh\n").unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&program, mode).unwrap();
        }
        let env: BTreeMap<&str, PathBuf> = [
            ("PATH", root.join("tools")),
            ("HOME", root.join("home")),
            ("RUSTC_WRAPPER", "testwrap".into()),
        ]
        .into();
        let get = |name: &str| env.get(name).map(|value| value.clone().into_os_string());
        let stamp = || resolve_cargo_compiler(&root, get, &[], Some("rustc 1")).wrappers;
        let before = stamp();
        std::fs::write(&home_copy, "#!/bin/sh\n# edited\n").unwrap();
        assert_ne!(before, stamp(), "the copy rustup would start changed");
    }

    /// A relative entry of PATH finds a bare wrapper name in another folder from each folder Cargo
    /// starts it in, so the stamp names none; a name with a folder in it is still stamped.
    #[test]
    fn a_wrapper_behind_a_relative_path_entry_has_no_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let stamp = |wrapper: &str, entries: &[&Path]| {
            let search = std::env::join_paths(entries).unwrap();
            let env = BTreeMap::from([("PATH", search), ("RUSTC_WRAPPER", wrapper.into())]);
            let get = |name: &str| env.get(name).cloned();
            resolve_cargo_compiler(dir.path(), get, &[], Some("rustc 1")).wrappers
        };
        let (absolute, relative) = (dir.path(), Path::new("bin"));
        assert_eq!(stamp("wrap", &[relative, absolute]), None);
        assert_eq!(stamp("wrap", &[absolute, Path::new("")]), None);
        assert!(stamp("wrap", &[absolute]).is_some());
        let named = Path::new(".").join("bin").join("wrap");
        assert!(stamp(named.to_str().unwrap(), &[relative, absolute]).is_some());
        assert_eq!(stamp("", &[relative]), Some(String::new()));
    }

    /// Lint takes its toolchain from the file rustup takes: in the nearest folder that holds one,
    /// `rust-toolchain` before `rust-toolchain.toml`, and in `rust-toolchain` one line is the
    /// channel alone.
    #[test]
    fn the_pin_is_the_toolchain_file_rustup_reads() {
        let dir = tempfile::tempdir().unwrap();
        let (outer, inner) = (dir.path(), dir.path().join("crate"));
        std::fs::create_dir(&inner).unwrap();
        let write = |folder: &Path, name: &str, text: &str| {
            std::fs::write(folder.join(name), text).unwrap();
            pin(&inner)
        };
        let toml = |channel: &str| format!("[toolchain]\nchannel = \"{channel}\"\n");
        let pinned = write(outer, "rust-toolchain.toml", &toml("1.90.0"));
        assert_eq!(pinned.as_deref(), Some("1.90.0"));
        let pinned = write(&inner, "rust-toolchain", "1.91.0\n");
        assert_eq!(
            pinned.as_deref(),
            Some("1.91.0"),
            "the nearer folder counts"
        );
        let pinned = write(&inner, "rust-toolchain.toml", &toml("1.92.0"));
        assert_eq!(pinned.as_deref(), Some("1.91.0"), "rustup reads it first");
        let pinned = write(&inner, "rust-toolchain", &toml("1.93.0"));
        assert_eq!(pinned.as_deref(), Some("1.93.0"), "its TOML form");
        let pinned = write(&inner, "rust-toolchain", "toolchain.channel = \"1.93.0\"\n");
        assert_eq!(pinned, None, "one line is a channel name, and this is none");
    }

    /// Only a file that names a release pins one, and it may leave out the patch or add the host.
    #[test]
    fn a_compiler_is_off_the_pin_only_when_its_release_is_another() {
        let dir = tempfile::tempdir().unwrap();
        let off = |channel: &str, release: &str| {
            std::fs::write(dir.path().join("rust-toolchain"), format!("{channel}\n")).unwrap();
            let said = format!("rustc {release} (abc 2026-11-25)\nrelease: {release}\nLLVM: 1\n");
            off_pin(dir.path(), &said)
        };
        for (channel, release) in [
            ("1.100.0", "1.100.0"),
            ("1.100", "1.100.1"),
            ("1.100.0-x86_64-unknown-linux-gnu", "1.100.0"),
            ("1.101.0-beta.2", "1.101.0-beta.2"),
            ("stable", "1.100.1"),
            ("nightly", "1.102.0-nightly"),
        ] {
            assert_eq!(off(channel, release), None, "{channel} {release}");
        }
        for (channel, release) in [
            ("1.100.0", "1.100.1"),
            ("1.100.1", "1.100.10"),
            ("1.10", "1.100.1"),
            ("1.100.0-x86_64-unknown-linux-gnu", "1.100.1"),
            ("1.100.0", "1.102.0-nightly"),
            // No machine has the channel of this day.
            ("nightly-1999-12-01", "1.102.0-nightly"),
            ("nightly-1999-12-01", "1.100.1"),
        ] {
            let wanted = Some((channel.to_owned(), release.to_owned()));
            assert_eq!(off(channel, release), wanted);
        }
        assert_eq!(off_pin(dir.path(), "no release"), None);
    }

    #[test]
    fn a_pin_names_the_same_compiler_every_day() {
        for channel in ["1.100.0", "1.100", "1.100.0-x86_64-unknown-linux-gnu"] {
            assert!(names_a_release(channel), "{channel}");
        }
        for channel in ["nightly-2026-12-01", "beta-2026-12-01-aarch64-apple-darwin"] {
            assert!(names_a_release(channel), "{channel}");
        }
        for channel in [
            "stable",
            "nightly",
            "stable-x86_64-unknown-linux-gnu",
            "mine",
        ] {
            assert!(!names_a_release(channel), "{channel}");
        }
    }

    #[test]
    fn a_nightly_is_named_with_its_day() {
        let said = |of: &str| format!("rustc\ncommit-date: 2026-11-30\nrelease: {of}\n");
        assert_eq!(release(&said("1.100.0")).as_deref(), Some("1.100.0"));
        assert_eq!(
            release(&said("1.102.0-nightly")).as_deref(),
            Some("1.102.0-nightly of 2026-11-30")
        );
    }

    #[test]
    fn native_workspace_resolves_the_app_rust_pin() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace = package.ancestors().nth(3).unwrap();
        assert!(
            workspace.join("rust-toolchain.toml").is_file(),
            "the app workspace declares its own Rust pin"
        );
        let expected = pin(workspace).expect("the workspace declares one exact Rust toolchain");
        assert_eq!(pin(package).as_deref(), Some(expected.as_str()));
    }
}
