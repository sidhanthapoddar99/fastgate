//! The pinned Rust toolchain: where Cargo keeps its home, and the installed toolchain a lint tool
//! runs from, with Cargo's dispatch kept on it.

use fastgate_lint::language::Toolchain;
use fastgate_lint::run::invoke;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Cargo treats an empty CARGO_HOME as unset and resolves a relative value from its cwd.
pub fn home(cwd: &Path, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("CARGO_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| user_home(get).map(|home| cwd.join(home).join(".cargo")))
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

/// A pinned toolchain's `bin` folder, which a lint tool runs from.
pub struct Launch {
    bin: PathBuf,
}

impl Launch {
    pub(crate) fn rustc(&self) -> PathBuf {
        self.beside("rustc")
    }

    /// The toolchain's program `name`.
    pub(crate) fn beside(&self, name: &str) -> PathBuf {
        self.bin.join(program_file(name))
    }

    fn installed(&self, tool: Tool) -> Vec<PathBuf> {
        let names: &[&str] = match tool {
            Tool::Clippy => &["cargo", "cargo-clippy", "clippy-driver", "rustc"],
            _ => &["rustfmt", "cargo", "rustc"],
        };
        names.iter().map(|name| self.beside(name)).collect()
    }
}

impl Toolchain for Launch {
    fn program(&self, tool: Tool) -> PathBuf {
        self.beside(tool.executable())
    }

    fn files(&self, tool: Tool) -> Vec<PathBuf> {
        self.installed(tool)
    }

    fn apply(&self, command: &mut Command) {
        // The search path the command already has, because it is the one its pass is kept under.
        let set = command.get_envs().find(|(name, _)| *name == "PATH");
        let path = set.and_then(|(_, value)| value).map(OsStr::to_owned);
        let path = path
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        if let Ok(path) = std::env::join_paths(
            std::iter::once(self.bin.clone()).chain(std::env::split_paths(&path)),
        ) {
            command.env("PATH", path);
        }
        // Cargo keeps what it learns about the compiler only when this names the toolchain's folder.
        // Mise sets the release alone, such as `1.100.1`.
        if let Some(name) = self.bin.parent().and_then(Path::file_name) {
            command.env("RUSTUP_TOOLCHAIN", name);
        }
        command
            .env("RUSTC", self.rustc())
            .env("RUSTC_WRAPPER", "")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
    }
}

/// The exact toolchain the unit's folder pins in its toolchain file, installed with every program
/// the unit's tool runs.
pub fn launch(unit: &Unit, root: &Path) -> invoke::Result<Launch> {
    let bad_pin = || {
        invoke::unreadable(
            unit,
            "requires an exact installed release in rust-toolchain.toml or rust-toolchain",
        )
    };
    let channel = pin(&unit.cwd(root)).ok_or_else(bad_pin)?;
    let release = channel.split('-').next().unwrap_or_default();
    let mut version = release.split('.').map(str::parse::<u32>);
    let (Some(Ok(1)), Some(Ok(minor)), Some(Ok(_)), None) = (
        version.next(),
        version.next(),
        version.next(),
        version.next(),
    ) else {
        return Err(bad_pin());
    };
    if unit.tool == Tool::Clippy && minor < 97 {
        return Err(invoke::unreadable(
            unit,
            "requires Cargo 1.97 or newer to deny warnings without changing build flags",
        ));
    }
    let rustup = rustup_home().ok_or_else(bad_pin)?;
    let name = if channel == release {
        format!("{channel}-{}", system())
    } else {
        channel
    };
    let toolchain = rustup.join("toolchains").join(name);
    let launch = Launch {
        bin: toolchain.join("bin"),
    };
    if !launch
        .installed(unit.tool)
        .iter()
        .all(|path| path.is_file())
    {
        return Err(bad_pin());
    }
    for triple in unit
        .args
        .iter()
        .filter_map(|arg| arg.strip_prefix("--target="))
    {
        let library = toolchain.join("lib/rustlib").join(triple).join("lib");
        if !library.is_dir() {
            return Err(invoke::unreadable(
                unit,
                &format!(
                    "has no standard library for `{triple}` in the pinned toolchain; \
                     install it with `rustup target add {triple}`"
                ),
            ));
        }
    }
    Ok(launch)
}

/// The channel the toolchain file that counts for `cwd` names, read as rustup reads it: the file is
/// the first of [`crate::pass::TOOLCHAIN_FILES`] in the nearest folder that holds one, and the one
/// without `.toml` holds either a single line, which is the channel alone, or TOML.
pub(crate) fn pin(cwd: &Path) -> Option<String> {
    let path = cwd
        .ancestors()
        .flat_map(|folder| crate::pass::TOOLCHAIN_FILES.map(|name| folder.join(name)))
        .find(|path| path.exists())?;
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
pub fn compiler(cwd: &Path, set: &BTreeMap<String, String>) -> Option<String> {
    let get = |name: &str| {
        let own = fastgate_base::env::lookup(set, name).map(OsString::from);
        own.or_else(|| std::env::var_os(name))
    };
    let given: Vec<_> = set.clone().into_iter().collect();
    resolve_cargo_compiler(cwd, get, &given, None).version
}

/// The channel that the toolchain file for `cwd` pins and the release that `compiler` says it is, when
/// they differ. A file that names no release, such as one that says `stable`, pins none.
pub fn off_pin(cwd: &Path, compiler: &str) -> Option<(String, String)> {
    let pinned = pin(cwd).filter(|channel| names_a_release(channel))?;
    let release = release(compiler)?;
    (!is_channel(&pinned, compiler)).then_some((pinned, release))
}

/// Whether `channel` always names the same compiler: a release, or a channel of one day.
pub(crate) fn names_a_release(channel: &str) -> bool {
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let year = |part: &str| part.len() == 4 && digits(part);
    channel.starts_with(|c: char| c.is_ascii_digit()) || channel.split('-').nth(1).is_some_and(year)
}

/// Whether the compiler that says `said` is the one that `channel`, which names a release, means. A
/// compiler does not say which day's channel it came in, so for one of those the toolchain that
/// rustup installed under that name is asked; while there is none, no compiler is it.
pub(crate) fn is_channel(channel: &str, said: &str) -> bool {
    if !channel.starts_with(|c: char| c.is_ascii_digit()) {
        let own = installed(channel).and_then(|at| {
            let rustc = at.join("bin/rustc");
            query_rustc_version(&at, rustc.as_os_str(), &[])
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
    let get = |name: &str| std::env::var_os(name).filter(|path| !path.is_empty());
    let set = get("RUSTUP_HOME").map(PathBuf::from);
    set.or_else(|| user_home(get).map(|home| home.join(".rustup")))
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

/// Resolves Cargo's effective compiler (`RUSTC`, `CARGO_BUILD_RUSTC`, `build.rustc` in Cargo's
/// config merge order, else `rustc` on PATH) and active wrappers (`RUSTC_WRAPPER`,
/// `CARGO_BUILD_RUSTC_WRAPPER`, `build.rustc-wrapper`, and the workspace wrapper).
///
/// Reuses `known_version` when the verdict cache already asked the exact same compiler.
pub(crate) fn resolve_cargo_compiler(
    cwd: &Path,
    get: impl Fn(&str) -> Option<OsString>,
    extra_env: &[(String, String)],
    known_version: Option<&str>,
) -> CompilerStamp {
    let mut cfg_rustc: Option<String> = None;
    let mut cfg_wrapper: Option<String> = None;
    let mut cfg_ws_wrapper: Option<String> = None;
    let mut sources = crate::inputs::cargo::Sources::default();
    let _ = sources.collect(cwd, &get, |path, doc| {
        let base = path.parent().and_then(Path::parent).unwrap_or(cwd);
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
    let rustc_prog = rustc_from_env
        .clone()
        .or_else(|| cfg_rustc.clone())
        .unwrap_or_else(|| "rustc".to_owned());

    let wrapper = env_opt("RUSTC_WRAPPER")
        .or_else(|| env_opt("CARGO_BUILD_RUSTC_WRAPPER"))
        .or(cfg_wrapper)
        .filter(|s| !s.is_empty());
    let ws_wrapper = env_opt("RUSTC_WORKSPACE_WRAPPER")
        .or_else(|| env_opt("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"))
        .or(cfg_ws_wrapper)
        .filter(|s| !s.is_empty());

    let named = [("w", wrapper.as_deref()), ("ww", ws_wrapper.as_deref())];
    let wrappers = format_wrappers(cwd, &get, named);

    let version = if let Some(known) = known_version
        && (rustc_from_env.is_some() || cfg_rustc.is_none())
    {
        Some(known.to_owned())
    } else {
        query_rustc_version(cwd, rustc_prog.as_ref(), extra_env)
    };

    CompilerStamp { version, wrappers }
}

fn resolve_config_prog(base: &Path, value: &str) -> String {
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

/// How long a compiler may take to say what it is. It is asked at the start of a command, before any
/// other limit counts, so one that stalls, as a version manager's shim can, must not hold the
/// command. A cold compiler on a slow disk or a full machine takes seconds.
const ANSWER_LIMIT: Duration = Duration::from_secs(30);

/// What `program -vV` prints in `cwd` with `extra_env` added: its whole output, or `None` when the
/// call failed, printed nothing or took longer than [`ANSWER_LIMIT`].
pub(crate) fn query_rustc_version(
    cwd: &Path,
    program: &OsStr,
    extra_env: &[(String, String)],
) -> Option<String> {
    rustc_version_within(cwd, program, extra_env, ANSWER_LIMIT)
}

fn rustc_version_within(
    cwd: &Path,
    program: &OsStr,
    extra_env: &[(String, String)],
    limit: Duration,
) -> Option<String> {
    /// The most of an answer that is read. A compiler prints a few hundred bytes.
    const MOST: u64 = 64 << 10;
    let mut cmd = Command::new(program);
    cmd.arg("-vV").current_dir(cwd);
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.envs(fastgate_base::env::ASK_ONLY);
    let (status, said) = fastgate_base::launch::bounded(&mut cmd, MOST, limit).ok()?;
    if !status.success() {
        return None;
    }
    let text = String::from_utf8(said).ok()?;
    (!text.trim().is_empty()).then_some(text)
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

    /// Windows gives each program the ending `.exe`, and no file has the bare name there.
    #[test]
    fn a_toolchains_programs_are_looked_up_by_their_file_names_on_this_system() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().to_owned();
        for name in ["cargo", "cargo-clippy", "clippy-driver", "rustc", "rustfmt"] {
            let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            std::fs::write(bin.join(file), "").unwrap();
        }
        let launch = Launch { bin };
        for tool in [Tool::Clippy, Tool::Rustfmt] {
            let mut programs = launch.installed(tool);
            programs.extend([launch.program(tool), launch.rustc()]);
            for program in programs {
                assert!(program.is_file(), "{}", program.display());
            }
        }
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

    /// A version is what a `-vV` call that succeeded printed, and nothing else answers.
    #[cfg(unix)]
    #[test]
    fn a_version_is_what_a_successful_call_printed() {
        let dir = tempfile::tempdir().unwrap();
        let ask = |program: &str| query_rustc_version(dir.path(), OsStr::new(program), &[]);
        assert_eq!(ask("echo").as_deref(), Some("-vV\n"));
        assert_eq!(ask("false"), None, "a call that failed");
        assert_eq!(ask("true"), None, "a call that said nothing");
    }

    /// A shim that stalls gives no answer, and nobody waits for it past the limit.
    #[cfg(unix)]
    #[test]
    fn a_compiler_that_stalls_gives_no_answer_at_the_limit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("rustc");
        std::fs::write(&shim, "#!/bin/sh\nexec sleep 20\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let began = std::time::Instant::now();
        let limit = Duration::from_millis(200);
        let said = rustc_version_within(dir.path(), shim.as_os_str(), &[], limit);
        assert_eq!(said, None);
        assert!(began.elapsed() < Duration::from_secs(10));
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
