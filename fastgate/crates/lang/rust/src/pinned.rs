//! The Rust that the project's toolchain file pins wins over the one the shell chooses. Rustup reads
//! `RUSTUP_TOOLCHAIN` and a folder's override before the file, and a version manager's shim sets the
//! variable itself, so each of them could make a run green on a Rust the project does not use.

use crate::toolchain::{self, Answer};
use fastgate_workspace::config::{Config, Run, RunKind, session_environment};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const VARIABLE: &str = "RUSTUP_TOOLCHAIN";

type Variables = BTreeMap<String, String>;

/// The compiler of the shell that the pinned one replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aside {
    pub pinned: String,
    pub used: String,
    /// What chose it, in words.
    pub chose: String,
    /// The value of [`VARIABLE`] that names it, when the shell gives one.
    pub named: Option<String>,
}

/// The variables that make every Cargo the pinned one, where an empty one is to be removed, and the
/// compiler they replace, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pinned {
    /// Never handed on: a process that got the answer from another has them set.
    #[serde(skip)]
    pub variables: Variables,
    /// The folder whose compiler was asked. In any other one, Cargo's config or an override of
    /// rustup's can choose another.
    pub folder: PathBuf,
    pub aside: Option<Aside>,
}

/// Whether the project's own config chooses the compiler of `run`: a variable of the target's, or
/// the shell's, when the project or its boundary passes it on.
pub fn project_chooses(_config: &Config, run: &Run) -> bool {
    let names = [VARIABLE, "RUSTC", "CARGO_BUILD_RUSTC"];
    run.pass_env.iter().any(|name| name == VARIABLE)
        || names.iter().any(|name| run.env.contains_key(*name))
}

/// The toolchain that the words of a target's `wrap` name for the Cargo under it: with the variable,
/// as in `env RUSTUP_TOOLCHAIN=1.99.0`, or as `rustup run 1.99.0` and `mise exec rust@1.99.0 --` do.
/// `None` when no word names one. A version manager can still choose one then, from its own config.
pub fn named_in(wrap: &[String]) -> Option<&str> {
    fn set(word: &str) -> Option<&str> {
        let variable = word.strip_prefix(VARIABLE);
        let named = variable.and_then(|rest| rest.strip_prefix('='));
        named.or_else(|| word.strip_prefix("rust@"))
    }
    let is_rustup = |word: &str| {
        Path::new(word)
            .file_stem()
            .is_some_and(|name| name == "rustup")
    };
    let run = || {
        let mut pairs = wrap.windows(2);
        let at = pairs.position(|pair| is_rustup(&pair[0]) && pair[1] == "run")?;
        let mut words = wrap[at + 2..].iter().map(String::as_str);
        words.find(|word| !word.starts_with('-'))
    };
    let set = wrap.iter().rev().find_map(|word| set(word));
    set.or_else(run).filter(|name| !name.is_empty())
}

/// Whether the toolchain `name` is of the release `channel`, as far as the names tell. It starts no
/// compiler, so a name such as `stable` is of none.
pub fn is_named(channel: &str, name: &str) -> bool {
    // A channel can leave out the patch, and each can name the host after the release.
    let holds = |whole: &str, part: &str, then: &[char]| {
        let rest = whole.strip_prefix(part);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(then))
    };
    holds(name, channel, &['.', '-'])
        || (toolchain::names_a_release(name) && holds(channel, name, &['-']))
}

/// Whether the compiler of `run`, which starts in `cwd`, can be another than the release its folder
/// pins, although Cargo in the folder of `pinned` uses that one. A folder that pins no release has
/// none to differ from.
pub fn can_differ(pinned: Option<&Pinned>, cwd: &Path, run: &Run) -> bool {
    let chooses = |name: &String| toolchain::chooses_compiler(name);
    let asked = pinned.is_some_and(|pinned| pinned.folder == cwd);
    let pin = || toolchain::pin(cwd).is_some_and(|channel| toolchain::names_a_release(&channel));
    (!asked || run.env.keys().any(chooses)) && pin()
}

fn passes(config: &Config) -> bool {
    config.all_pass_env().iter().any(|name| name == VARIABLE)
}

/// Whether [`settle`] can change what this shell says of Rust, as far as the main folder tells
/// without the config.
pub fn may_replace(root: &Path) -> bool {
    std::env::var_os(VARIABLE).is_some() && toolchain::pin(root).is_some()
}

/// What makes the project's pinned release the one of every Cargo that starts from this process.
/// `None` when no release is pinned, when the folders of the Rust targets do not share one pin, when
/// the project passes the shell's choice on, and when no variable makes the pinned one the compiler,
/// as with a `RUSTC` in the shell. The shell's compiler then stays. A shell that chooses nothing and
/// has the pinned one costs one question and changes nothing. Where the shell's compiler does not say
/// what it is, or is not installed, the pinned one still takes its place when it can.
///
/// A shell that names a toolchain gets the pinned one's name in its place, never no name. A test can
/// start Cargo in a temporary folder, where rustup finds no toolchain file and, with no name either,
/// takes the machine's default.
pub fn settle(root: &Path, config: &Config) -> Option<Pinned> {
    if passes(config) {
        return None;
    }
    let (folder, channel) = one_pin(root, config)?;
    let shell = toolchain::ask_compiler(&folder, &Variables::new());
    let name = std::env::var_os(VARIABLE).filter(|name| !name.is_empty());
    let named = name.is_some();
    let missing = || toolchain::lacks(&channel, &|name| std::env::var_os(name));
    // Rustup says the same to Cargo, and it then reads the whole file, with the components in it.
    if shell == Answer::Nothing && !named && missing() {
        return None;
    }
    let is_pinned = |said: &str| toolchain::is_channel(&channel, said);
    let right = matches!(&shell, Answer::Version(said) if is_pinned(said));
    if right && !named {
        return Some(Pinned {
            variables: BTreeMap::from([(VARIABLE.to_owned(), String::new())]),
            folder,
            aside: None,
        });
    }
    let missing = missing();
    let ask = |set: &Variables| {
        // A shim would hand the question to rustup, and an old one installs the missing release.
        if missing && !toolchain::starts_rustup(&folder, set) {
            return Answer::Unknown;
        }
        toolchain::ask_compiler(&folder, set)
    };
    let by_name = by_name(&channel);
    let past = past_shims(&folder, &by_name, &config.remove_path);
    let (at, variables, said) = first_right([Some(by_name), past], ask, is_pinned)?;
    let shim = (at == 1).then(|| first_rustc(&folder)).flatten();
    let shim = shim.filter(|at| !toolchain::beside_rustup(at));
    let used = match shell {
        _ if right => None,
        Answer::Version(said) => {
            Some(toolchain::release(&said).unwrap_or_else(|| "unknown".to_owned()))
        }
        // The shell names a release that is not installed. With no answer now, the pinned one is not
        // installed either, and nothing runs.
        Answer::Nothing if said.is_some() => name.and_then(|name| name.into_string().ok()),
        Answer::Nothing | Answer::Unknown => None,
    };
    let pinned = said.as_deref().and_then(toolchain::release);
    let pinned = pinned.unwrap_or_else(|| channel.clone());
    Some(Pinned {
        variables,
        folder,
        aside: used.map(|used| Aside::new(pinned, used, shim)),
    })
}

/// The first of `tries` that makes the pinned release the compiler, with its place and what the
/// compiler said. No compiler at all is right too: rustup does not have the pinned release, and says
/// so to Cargo and how to install it. Any other compiler would answer for a release the project does not
/// use, and so could one that nothing is known of.
fn first_right(
    tries: [Option<Variables>; 2],
    ask: impl Fn(&Variables) -> Answer,
    is_pinned: impl Fn(&str) -> bool,
) -> Option<(usize, Variables, Option<String>)> {
    let mut tries = tries.into_iter().enumerate();
    tries.find_map(|(at, set)| {
        let set = set?;
        match ask(&set) {
            Answer::Version(said) if is_pinned(&said) => Some((at, set, Some(said))),
            Answer::Nothing => Some((at, set, None)),
            Answer::Version(_) | Answer::Unknown => None,
        }
    })
}

/// The variable that names the toolchain of `channel`, by its folder when it is installed.
fn by_name(channel: &str) -> Variables {
    let folder = toolchain::installed(channel);
    let name = folder.as_deref().and_then(Path::file_name);
    let name = name.map(|name| name.to_string_lossy().into_owned());
    BTreeMap::from([(
        VARIABLE.to_owned(),
        name.unwrap_or_else(|| channel.to_owned()),
    )])
}

impl Aside {
    /// `shim` is the program that chose `used`, when it was no setting of rustup's.
    fn new(pinned: String, used: String, shim: Option<PathBuf>) -> Self {
        let named = std::env::var(VARIABLE).ok();
        let named = named.filter(|name| !name.is_empty() && shim.is_none());
        let chose = match (&named, shim) {
            (Some(name), _) => format!("`{VARIABLE}={name}` in this shell"),
            (None, Some(shim)) => format!("the shim `{}`", shim.display()),
            (None, None) => "a `rustup override` of the folder".to_owned(),
        };
        Self {
            pinned,
            used,
            chose,
            named,
        }
    }
}

/// The one release that the folders work starts in pin, with the first folder that starts a Rust
/// target, else the first that pins it. A folder that starts a Rust target must pin it; any other may
/// pin nothing.
fn one_pin(root: &Path, config: &Config) -> Option<(PathBuf, String)> {
    let mut folders = BTreeMap::from([(root, false)]);
    for run in config.runs.values() {
        let rust = matches!(run.kind, RunKind::Rust(_));
        *folders
            .entry(run.cwd.as_deref().unwrap_or(root))
            .or_default() |= rust;
    }
    let mut found: Option<(PathBuf, String)> = None;
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by_key(|(_, rust)| !rust);
    for (folder, rust) in folders {
        match toolchain::pin(folder).filter(|channel| toolchain::names_a_release(channel)) {
            Some(channel) if found.as_ref().is_some_and(|(_, other)| *other != channel) => {
                return None;
            }
            Some(channel) => {
                found.get_or_insert((folder.to_owned(), channel));
            }
            None if rust => return None,
            None => {}
        }
    }
    found
}

/// `variables` with the folder of rustup's own programs first on the search path, where they come
/// before a shim that sets the toolchain itself. They still take `+<toolchain>`.
fn past_shims(folder: &Path, variables: &Variables, remove: &[String]) -> Option<Variables> {
    let search = std::env::var_os("PATH")?;
    let home = toolchain::home(folder, |name| std::env::var_os(name)).map(|home| home.join("bin"));
    // Do not bring back a folder that would trigger another restart.
    let home = home.filter(|bin| !session_environment::removes_folder(bin, remove));
    let bin = home.into_iter().chain(std::env::split_paths(&search));
    let mut bin = bin.filter(|bin| bin.is_absolute());
    let bin = bin.find(|bin| toolchain::beside_rustup(&bin.join("rustc")))?;
    let entries = std::iter::once(bin).chain(std::env::split_paths(&search));
    let search: OsString = std::env::join_paths(entries).ok()?;
    let mut variables = variables.clone();
    variables.insert("PATH".to_owned(), search.into_string().ok()?);
    Some(variables)
}

fn first_rustc(folder: &Path) -> Option<PathBuf> {
    let search = std::env::var_os("PATH")?;
    fastgate_base::executable::candidates(folder, &search, "rustc")
        .find(|at| fastgate_base::executable::is_executable(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What [`first_right`] takes when the compiler answers each try in turn as `answers` says.
    fn taken(answers: [Answer; 2]) -> Option<(usize, Option<String>)> {
        let set = |at: usize| Variables::from([(VARIABLE.to_owned(), at.to_string())]);
        let ask = |set: &Variables| answers[set[VARIABLE].parse::<usize>().unwrap()].clone();
        let right = first_right([0, 1].map(|at| Some(set(at))), ask, |said| said == "pinned")?;
        assert_eq!(right.1, set(right.0));
        Some((right.0, right.2))
    }

    #[test]
    fn a_wrap_names_a_toolchain_in_its_words() {
        let named = |wrap: &str| {
            let words: Vec<_> = wrap.split(' ').map(str::to_owned).collect();
            named_in(&words).map(str::to_owned)
        };
        for wrap in [
            "env RUSTUP_TOOLCHAIN=1.99.0",
            "/usr/bin/env A=1 RUSTUP_TOOLCHAIN=1.98.0 RUSTUP_TOOLCHAIN=1.99.0 nice",
            "rustup run 1.99.0",
            "nice /a/bin/rustup run --install 1.99.0",
            "mise exec node@24 rust@1.99.0 --",
        ] {
            assert_eq!(named(wrap).as_deref(), Some("1.99.0"), "{wrap}");
        }
        for wrap in [
            "mise exec --",
            "env RUSTUP_TOOLCHAIN= nice",
            "rustup show",
            "env MY_RUSTUP_TOOLCHAIN=1.99.0",
        ] {
            assert_eq!(named(wrap), None, "{wrap}");
        }
    }

    #[test]
    fn a_name_is_of_the_pinned_release_with_its_patch_or_host() {
        let host = "1.100.1-x86_64-unknown-linux-gnu";
        for (channel, name) in [
            ("1.100.1", "1.100.1"),
            ("1.100.1", host),
            (host, "1.100.1"),
            ("1.100", "1.100.1"),
            (
                "nightly-2026-12-01",
                "nightly-2026-12-01-x86_64-unknown-linux-gnu",
            ),
        ] {
            assert!(is_named(channel, name), "{channel} {name}");
        }
        for (channel, name) in [
            ("1.100.1", "1.100.10"),
            ("1.100.1", "1.100"),
            ("1.100.1", "stable"),
            ("nightly-2026-12-01", "nightly"),
        ] {
            assert!(!is_named(channel, name), "{channel} {name}");
        }
    }

    /// A shim that stalls when it is given the pinned release's name still comes first on the search
    /// path, so Cargo would build with whatever it starts.
    #[test]
    fn a_compiler_that_nothing_is_known_of_is_not_the_pinned_one() {
        let version = |said: &str| Answer::Version(said.to_owned());
        let pinned = || Some("pinned".to_owned());
        let (other, unknown) = (|| version("other"), || Answer::Unknown);
        for (answers, right) in [
            ([version("pinned"), unknown()], Some((0, pinned()))),
            ([unknown(), version("pinned")], Some((1, pinned()))),
            ([other(), unknown()], None),
            ([other(), other()], None),
            // Rustup says that the release is not installed.
            ([Answer::Nothing, unknown()], Some((0, None))),
        ] {
            assert_eq!(taken(answers.clone()), right, "{answers:?}");
        }
    }
}
