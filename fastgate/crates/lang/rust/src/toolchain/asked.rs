//! The questions to a compiler, what it is and where its toolchain lies: how long one may take, that
//! a run asks each once where it can, and that no toolchain is installed for it.

use super::{home_of_rustup, names_a_day, pin};
use fastgate_base::executable::{candidates, is_executable, which};
use fastgate_base::launch::{Unanswered, bounded};
use fastgate_base::started::asking;
use fastgate_base::sync::lock;
use fastgate_workspace::config::session_environment;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// How long a compiler may take to say what it is. It is asked at the start of a command, before any
/// other limit counts, so one that stalls, as a version manager's shim can, must not hold the
/// command. A cold compiler on a slow disk or a full machine takes seconds.
const LIMIT: Duration = Duration::from_secs(30);

/// The variables of a command, by name.
pub(crate) type Get<'a> = dyn Fn(&str) -> Option<OsString> + 'a;

/// What came of the question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The whole output, such as that of `-vV`.
    Version(String),
    /// There is no compiler: the program itself failed or printed nothing, or rustup has no
    /// toolchain for it.
    Nothing,
    /// Nothing is known: the answer did not come in time or could not be read, or nobody was asked.
    Unknown,
}

impl Answer {
    pub(crate) fn version(self) -> Option<String> {
        match self {
            Self::Version(said) => Some(said),
            Self::Nothing | Self::Unknown => None,
        }
    }
}

/// What this run knows of its compilers. Each question is a digest, because it goes to other
/// processes of the run on their command lines, and a variable can hold a secret.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Known {
    /// The questions that got no answer in time, which nobody asks again.
    late: BTreeSet<String>,
    /// The folder of the toolchain that each question for one named.
    homes: BTreeMap<String, Option<PathBuf>>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known {
    late: BTreeSet::new(),
    homes: BTreeMap::new(),
});

/// What is known so far, for another process of the same run.
pub fn known() -> Known {
    lock(&KNOWN).clone()
}

/// Takes what [`known`] gave in another process of the same run.
pub fn know(other: Known) {
    let mut known = lock(&KNOWN);
    known.late.extend(other.late);
    known.homes.extend(other.homes);
}

/// Whether the variable `name` can choose which compiler starts.
pub(crate) fn chooses_compiler(name: &str) -> bool {
    const STARTS: [&str; 8] = [
        "PATH",
        "HOME",
        "USERPROFILE",
        "RUST",
        "CARGO",
        "MISE_",
        "ASDF_",
        "XDG_",
    ];
    let name = fastgate_base::env::fold_name(name.to_owned());
    STARTS.iter().any(|start| name.starts_with(start))
}

/// The digest of a question: the program, its words, the folder, and each variable that can choose a compiler,
/// where an empty one counts as none. A mark of the session, such as `MISE_SHELL`, chooses none, and
/// fastgate's restart drops it.
fn question(cwd: &Path, (program, words): (&OsStr, &[&str]), set: &[(String, String)]) -> String {
    let mut variables: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    variables.extend(set.iter().map(|(name, value)| (name.into(), value.into())));
    variables.retain(|name, value| {
        !value.is_empty()
            && name.to_str().is_some_and(chooses_compiler)
            && !session_environment::strips(name, value, &[], &[])
    });
    let variables = variables.iter().flat_map(|(name, value)| [name, value]);
    let mut key = Sha256::new();
    let words = words.iter().map(OsStr::new);
    for part in [cwd.as_os_str(), program]
        .into_iter()
        .chain(words)
        .chain(variables.map(OsString::as_os_str))
    {
        let part = part.as_encoded_bytes();
        key.update((part.len() as u64).to_le_bytes());
        key.update(part);
    }
    fastgate_base::hex::encode(&key.finalize()[..16])
}

/// What makes a compiler say what it is.
const VERSION: &[&str] = &["-vV"];
/// What makes a compiler name the folder of its toolchain.
const HOME: &[&str] = &["--print", "sysroot"];

/// What `program -vV` prints in `cwd` with the variables `set` over this process's own.
pub(crate) fn ask(cwd: &Path, program: &OsStr, set: &[(String, String)]) -> Answer {
    ask_within(cwd, (program, VERSION), set, LIMIT)
}

fn ask_within(
    cwd: &Path,
    (program, words): (&OsStr, &[&str]),
    set: &[(String, String)],
    limit: Duration,
) -> Answer {
    /// The most of an answer that is read. A compiler prints a few hundred bytes.
    const MOST: u64 = 64 << 10;
    let question = || question(cwd, (program, words), set);
    let was_late = {
        let known = lock(&KNOWN);
        !known.late.is_empty() && known.late.contains(&question())
    };
    if was_late {
        return Answer::Unknown;
    }
    let mut command = Command::new(program);
    command
        .args(words)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .envs(set.iter().map(|(name, value)| (name, value)))
        .envs(fastgate_base::env::ASK_ONLY);
    let said = match asking(|| bounded(&mut command, MOST, limit)) {
        Ok((status, said)) if status.success() => String::from_utf8(said).ok(),
        Ok(_) | Err(Unanswered::NotStarted) => None,
        Err(why) => {
            if why == Unanswered::Late {
                lock(&KNOWN).late.insert(question());
            }
            return Answer::Unknown;
        }
    };
    said.filter(|said| !said.trim().is_empty())
        .map_or(Answer::Nothing, Answer::Version)
}

/// As [`ask`], for the compiler `rustc` that a Cargo in `cwd` starts with the variables `get`. Only
/// rustup itself can say that there is none: another program, such as a version manager's shim, can
/// fail once and start a compiler for Cargo later.
pub(super) fn ask_of_cargo(
    cwd: &Path,
    rustc: &str,
    get: &Get<'_>,
    set: &[(String, String)],
) -> Answer {
    ask_words((cwd, rustc, VERSION), get, set)
}

fn ask_words(
    (cwd, rustc, words): (&Path, &str, &[&str]),
    get: &Get<'_>,
    set: &[(String, String)],
) -> Answer {
    if would_install(cwd, rustc, get) {
        return Answer::Nothing;
    }
    match ask_within(cwd, (rustc.as_ref(), words), set, LIMIT) {
        Answer::Nothing if !starts_rustup(cwd, rustc, get) => Answer::Unknown,
        answer => answer,
    }
}

/// The folder of the toolchain whose `rustc` starts in `cwd` with the variables `get`. A run asks
/// once for each deciding folder, also when several checks need it at the same time.
pub(super) fn home(cwd: &Path, get: &Get<'_>) -> Option<PathBuf> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = lock(&ONE_AT_A_TIME);
    let set: Vec<_> = ["PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), get(name)?.into_string().ok()?)))
        .collect();
    let anchor = if starts_rustup(cwd, "rustc", get) {
        let mut env = BTreeMap::new();
        for name in [
            "PATH",
            "RUSTUP_HOME",
            "RUSTUP_TOOLCHAIN",
            "HOME",
            "USERPROFILE",
        ] {
            if let Some(value) = get(name).or_else(|| std::env::var_os(name))
                && let Ok(text) = value.into_string()
            {
                env.insert(name.to_owned(), text);
            }
        }
        fastgate_run::verdict_cache::rustup_deciding_folder(cwd, &env)
    } else {
        cwd.to_owned()
    };
    let question = question(&anchor, ("rustc".as_ref(), HOME), &set);
    if let Some(home) = lock(&KNOWN).homes.get(&question) {
        return home.clone();
    }
    let said = ask_words((&anchor, "rustc", HOME), get, &set).version();
    let home = said.map(|said| PathBuf::from(said.trim_end()));
    let home = home.filter(|home| home.is_absolute());
    lock(&KNOWN).homes.insert(question, home.clone());
    home
}

/// Whether `program`, started in `cwd` with the variables `get`, is rustup's own and rustup lacks the
/// toolchain it is to start. An old rustup installs one for any question, and a limit would stop it in
/// the middle, so it must not be asked.
pub(crate) fn would_install(cwd: &Path, program: &str, get: &Get<'_>) -> bool {
    let named = get(crate::pinned::VARIABLE).filter(|name| !name.is_empty());
    let lacks = match &named {
        Some(name) => name.to_str().is_some_and(|name| lacks(name, get)),
        None => pin(cwd).is_some_and(|channel| lacks(&channel, get)) && !may_override(get),
    };
    lacks && starts_rustup(cwd, program, get)
}

/// Whether rustup certainly has no toolchain of `channel`. A name can leave out the system, or give a
/// part of it, so every toolchain of the same release, day or name counts as one.
pub(crate) fn lacks(channel: &str, get: &Get<'_>) -> bool {
    let words = if names_a_day(channel) { 4 } else { 1 };
    let words: Vec<_> = channel.split('-').take(words).collect();
    let wanted = words.join("-");
    let Some(home) = home_of_rustup(get).filter(|_| !channel.contains(std::path::is_separator))
    else {
        return false;
    };
    let same = |name: OsString| {
        let name = name.to_string_lossy();
        let rest = name.strip_prefix(&wanted);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };
    match std::fs::read_dir(home.join("toolchains")) {
        Ok(mut all) => !all.any(|one| one.map_or(true, |one| same(one.file_name()))),
        Err(why) => why.kind() == ErrorKind::NotFound,
    }
}

/// Whether rustup may have an override for a folder, which it can take before the toolchain file.
fn may_override(get: &Get<'_>) -> bool {
    let Some(home) = home_of_rustup(get) else {
        return true;
    };
    let settings = match std::fs::read_to_string(home.join("settings.toml")) {
        Ok(text) => toml::from_str::<toml::Value>(&text),
        Err(why) => return why.kind() != ErrorKind::NotFound,
    };
    settings.map_or(true, |settings| {
        let overrides = settings.get("overrides").and_then(toml::Value::as_table);
        overrides.is_some_and(|overrides| !overrides.is_empty())
    })
}

/// Whether `rustc`, started in `cwd` with the variables `get`, is one of rustup's own programs.
pub(super) fn starts_rustup(cwd: &Path, rustc: &str, get: &Get<'_>) -> bool {
    let search = get("PATH").unwrap_or_default();
    which(cwd, &search, rustc).is_some_and(|rustc| beside_rustup(&rustc))
}

/// Whether `rustc` is one of rustup's own programs, which read its settings. They are links to one
/// program, or copies of it, and it has rustup's name. A version manager can have a shim for each of
/// them too: mise links all to itself, and asdf writes a script for each.
pub(crate) fn beside_rustup(rustc: &Path) -> bool {
    let Some(bin) = rustc.parent() else {
        return false;
    };
    let file = |name| {
        let mut found = candidates(bin, bin.as_os_str(), name).filter(|at| is_executable(at));
        let real = std::fs::canonicalize(found.next()?).ok()?;
        let size = real.metadata().ok()?.len();
        Some((real, size))
    };
    let Some((rustup, size)) = file("rustup") else {
        return false;
    };
    let named = rustup.file_name().and_then(OsStr::to_str);
    named.is_some_and(|name| name.starts_with("rustup"))
        && ["cargo", "rustc"].map(file).iter().all(|other| {
            let same = other.as_ref().map(|(_, size)| *size);
            same == Some(size)
        })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn program(at: &Path, does: &str) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, format!("#!/bin/sh\n{does}\n")).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A version is what a `-vV` call that succeeded printed, and nothing else answers.
    #[test]
    fn a_version_is_what_a_successful_call_printed() {
        let dir = tempfile::tempdir().unwrap();
        let ask = |program: &str| ask(dir.path(), OsStr::new(program), &[]);
        assert_eq!(ask("echo"), Answer::Version("-vV\n".into()));
        assert_eq!(ask("false"), Answer::Nothing, "a call that failed");
        assert_eq!(ask("true"), Answer::Nothing, "a call that said nothing");
        assert_eq!(ask("no-such-compiler"), Answer::Nothing);
    }

    /// Nobody waits for a shim that stalls past the limit. It is asked once with each set of the
    /// variables that can choose a compiler, and another process of the run knows it too.
    #[test]
    fn a_compiler_that_stalls_is_unknown_at_the_limit_and_is_not_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let (shim, asked) = (dir.path().join("rustc"), dir.path().join("rustc.asked"));
        program(&shim, "echo >> \"$0.asked\"\nexec sleep 20");
        let ask = |set: &[(&str, &str)]| {
            let set: Vec<_> = (set.iter().map(|(a, b)| (a.to_string(), b.to_string()))).collect();
            let limit = Duration::from_secs(1);
            let asked_for = (shim.as_os_str(), VERSION);
            assert_eq!(
                ask_within(dir.path(), asked_for, &set, limit),
                Answer::Unknown
            );
            std::fs::read_to_string(&asked).unwrap().lines().count()
        };
        let began = std::time::Instant::now();
        let unnamed = ("RUSTUP_TOOLCHAIN", "");
        assert_eq!(ask(&[unnamed]), 1);
        assert_eq!(ask(&[unnamed, ("OF_A_TEST", "1")]), 1);
        assert_eq!(ask(&[("RUSTUP_TOOLCHAIN", "1.2.3")]), 2);
        assert!(began.elapsed() < Duration::from_secs(12));
        let known = known();
        assert_eq!(known.late.len(), 2);
        lock(&KNOWN).late.clear();
        know(known);
        assert_eq!(ask(&[unnamed]), 2, "a process that was told of it");
    }

    /// A restart drops the marks of the session, and the process after it must know the question.
    #[test]
    fn the_marks_of_a_session_make_no_other_question() {
        let digest = |name: &str| {
            let set = [(name.to_owned(), "1".to_owned())];
            question(Path::new("/a"), (OsStr::new("rustc"), VERSION), &set)
        };
        let plain = digest("OF_A_TEST");
        for name in ["MISE_SHELL", "XDG_SESSION_ID", "XDG_SEAT"] {
            assert_eq!(digest(name), plain, "{name}");
        }
        for name in ["MISE_ENV", "XDG_CONFIG_HOME", "RUSTUP_TOOLCHAIN", "PATH"] {
            assert_ne!(digest(name), plain, "{name}");
        }
    }

    /// Rustup says that it has no toolchain. A shim that fails says nothing of what it starts later.
    #[test]
    fn only_rustup_can_say_that_there_is_no_compiler() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        program(&at("alone/rustc"), "exit 1");
        program(&at("mise"), "exit 1");
        std::fs::create_dir(at("links")).unwrap();
        for name in ["rustup", "cargo", "rustc"] {
            program(&at("rustup").join(name), "exit 1");
            program(&at("scripts").join(name), &format!("exit 1 # {name}"));
            std::os::unix::fs::symlink(at("mise"), at("links").join(name)).unwrap();
        }
        let ask = |bin: &str| {
            let search = dir.path().join(bin).display().to_string();
            let get = |name: &str| (name == "PATH").then(|| OsString::from(&search));
            let set = [("PATH".to_owned(), search.clone())];
            ask_of_cargo(dir.path(), "rustc", &get, &set)
        };
        for shims in ["alone", "links", "scripts"] {
            assert_eq!(ask(shims), Answer::Unknown, "{shims}");
        }
        assert_eq!(ask("rustup"), Answer::Nothing);
    }

    /// What a fake rustup with the toolchains `installed` and the settings `settings` is asked in a
    /// folder that pins 1.2.3, with the variables `set`.
    fn rustups(installed: &[&str], settings: &str, set: &[(&str, &str)]) -> (Answer, bool) {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["rustup", "cargo", "rustc"] {
            program(&at("bin").join(name), "echo >> \"$0.asked\"\necho rustc");
        }
        // A compiler of its own, with no rustup beside it.
        program(&at("own/rustc"), "echo rustc");
        for name in installed {
            std::fs::create_dir_all(at("home/toolchains").join(name)).unwrap();
        }
        std::fs::create_dir_all(at("home")).unwrap();
        std::fs::write(at("home/settings.toml"), settings).unwrap();
        std::fs::write(at("rust-toolchain"), "1.2.3\n").unwrap();
        let variable = |name: &str, value: PathBuf| (name.to_owned(), value.display().to_string());
        let mut all = vec![
            variable("PATH", at("bin")),
            variable("RUSTUP_HOME", at("home")),
        ];
        all.extend(set.iter().map(|(name, value)| {
            let value = value.replace("$dir", dir.path().to_str().unwrap());
            (name.to_string(), value)
        }));
        let get = |name: &str| {
            let found = all.iter().rev().find(|(own, _)| own == name);
            found.map(|(_, value)| OsString::from(value))
        };
        let rustc = get("RUSTC").map_or("rustc".into(), |own| own.into_string().unwrap());
        let said = ask_of_cargo(dir.path(), &rustc, &get, &all);
        (said, at("bin/rustc.asked").exists())
    }

    #[test]
    fn rustup_is_not_asked_for_a_toolchain_it_would_have_to_install() {
        let version = || Answer::Version("rustc\n".into());
        let own = "1.2.3-x86_64-unknown-linux-gnu";
        let other = "9.9.9-x86_64-unknown-linux-gnu";
        let day = "nightly-2026-12-01-x86_64-unknown-linux-gnu";
        for (installed, name) in [
            (&[][..], ""),
            (&[other], ""),
            (&[own], "9.9.9"),
            (&[own], "nightly-2026-12-01"),
            (&[day], "nightly-2026-12-02"),
        ] {
            let said = rustups(installed, "", &[("RUSTUP_TOOLCHAIN", name)]);
            assert_eq!(said, (Answer::Nothing, false), "{installed:?} {name}");
        }
        for (installed, name) in [
            (&[own][..], ""),
            (&[other], "9.9.9"),
            // Named in part, or in another way than this program would.
            (&["1.2.3-aarch64-apple-darwin"], "1.2.3-x86_64"),
            (&[day], "nightly-2026-12-01"),
            (&[], "/a/toolchain"),
        ] {
            let said = rustups(installed, "", &[("RUSTUP_TOOLCHAIN", name)]);
            assert_eq!(said, (version(), true), "{installed:?} {name}");
        }
        // An override comes before the file, and a compiler of its own installs nothing.
        let overrides = "[overrides]\n\"/a\" = \"9.9.9\"\n";
        assert_eq!(rustups(&[other], overrides, &[]), (version(), true));
        let own = [("RUSTC", "$dir/own/rustc")];
        assert_eq!(rustups(&[], "", &own), (version(), false));
    }
}
