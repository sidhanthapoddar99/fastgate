//! The Rust that the project's toolchain file pins wins over the one the shell chooses. Rustup reads
//! `RUSTUP_TOOLCHAIN` and a folder's override before the file, and a version manager's shim sets the
//! variable itself, so each of them could make a run green on a Rust the project does not use.

use crate::toolchain::{self, compiler};
use fastgate_workspace::config::{Config, Run, RunKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const VARIABLE: &str = "RUSTUP_TOOLCHAIN";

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
    pub variables: BTreeMap<String, String>,
    /// The folder whose compiler was asked. In any other one, Cargo's config or an override of
    /// rustup's can choose another.
    pub folder: PathBuf,
    pub aside: Option<Aside>,
}

/// Whether the project's own config chooses the compiler of `run`: a variable of the target's, or
/// the shell's, when the project passes it on.
pub fn project_chooses(config: &Config, run: &Run) -> bool {
    let names = [VARIABLE, "RUSTC", "CARGO_BUILD_RUSTC"];
    passes(config) || names.iter().any(|name| run.env.contains_key(*name))
}

/// Whether the compiler of `run`, which starts in `cwd`, can be another than the release its folder
/// pins, although Cargo in the folder of `pinned` uses that one. A folder that pins no release has
/// none to differ from.
pub fn can_differ(pinned: Option<&Pinned>, cwd: &Path, run: &Run) -> bool {
    let starts = [
        "PATH",
        "HOME",
        "USERPROFILE",
        "RUST",
        "CARGO",
        "MISE_",
        "ASDF_",
        "XDG_",
    ];
    let chooses = |name: &String| {
        let name = fastgate_base::env::fold_name(name.clone());
        starts.iter().any(|start| name.starts_with(start))
    };
    let asked = pinned.is_some_and(|pinned| pinned.folder == cwd);
    let pin = || toolchain::pin(cwd).is_some_and(|channel| toolchain::names_a_release(&channel));
    (!asked || run.env.keys().any(chooses)) && pin()
}

fn passes(config: &Config) -> bool {
    config.pass_env.iter().any(|name| name == VARIABLE)
}

/// What makes the project's pinned release the one of every Cargo that starts from this process.
/// `None` when no release is pinned, when the folders of the Rust targets do not share one pin, when
/// the project passes the shell's choice on, and when no variable makes the pinned one the compiler,
/// as with a `RUSTC` in the shell. The shell's compiler then stays. A shell that chooses nothing and
/// has the pinned one costs one question and changes nothing.
pub fn settle(root: &Path, config: &Config) -> Option<Pinned> {
    if passes(config) {
        return None;
    }
    let (folder, channel) = one_pin(root, config)?;
    let shell = compiler(&folder, &BTreeMap::new())?;
    let is_pinned = |said: &str| toolchain::is_channel(&channel, said);
    let named = std::env::var_os(VARIABLE).is_some_and(|name| !name.is_empty());
    let right = is_pinned(&shell);
    let unnamed = BTreeMap::from([(VARIABLE.to_owned(), String::new())]);
    if right && !named {
        return Some(Pinned {
            variables: unnamed,
            folder,
            aside: None,
        });
    }
    // No answer is right too: the pinned release is not installed, and rustup says so and how to
    // install it. Any other compiler would answer for a release the project does not use.
    let gives = |set: BTreeMap<String, String>| {
        let said = compiler(&folder, &set);
        let right = said.as_deref().is_none_or(is_pinned);
        right.then_some((set, said))
    };
    // The toolchain file alone comes first, because a pass counts the variable, and the shells that
    // name the pinned release then share their passes with those that name none.
    let alone = named.then(|| gives(unnamed)).flatten();
    let ((variables, said), shim) = match alone.or_else(|| gives(by_name(&channel))) {
        Some(given) => (given, None),
        None => (
            gives(past_shims(&folder, &by_name(&channel))?)?,
            first_rustc(&folder).filter(|at| !beside_rustup(at)),
        ),
    };
    if right {
        return Some(Pinned {
            variables,
            folder,
            aside: None,
        });
    }
    let pinned = said
        .as_deref()
        .and_then(toolchain::release)
        .unwrap_or_else(|| channel.clone());
    let used = toolchain::release(&shell).unwrap_or_else(|| "unknown".to_owned());
    Some(Pinned {
        variables,
        folder,
        aside: Some(Aside::new(pinned, used, shim)),
    })
}

/// The variable that names the toolchain of `channel`, by its folder when it is installed.
fn by_name(channel: &str) -> BTreeMap<String, String> {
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
fn past_shims(
    folder: &Path,
    variables: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let search = std::env::var_os("PATH")?;
    let home = toolchain::home(folder, |name| std::env::var_os(name)).map(|home| home.join("bin"));
    let bin = home.into_iter().chain(std::env::split_paths(&search));
    let mut bin = bin.filter(|bin| bin.is_absolute());
    let bin = bin.find(|bin| beside_rustup(&bin.join("rustc")))?;
    let entries = std::iter::once(bin).chain(std::env::split_paths(&search));
    let search: OsString = std::env::join_paths(entries).ok()?;
    let mut variables = variables.clone();
    variables.insert("PATH".to_owned(), search.into_string().ok()?);
    Some(variables)
}

/// Whether `rustc` is one of rustup's own programs, which read its settings.
fn beside_rustup(rustc: &Path) -> bool {
    let Some(bin) = rustc.parent() else {
        return false;
    };
    let has = |name| {
        fastgate_base::executable::candidates(bin, bin.as_os_str(), name)
            .any(|at| fastgate_base::executable::is_executable(&at))
    };
    has("rustup") && has("cargo") && has("rustc")
}

fn first_rustc(folder: &Path) -> Option<PathBuf> {
    let search = std::env::var_os("PATH")?;
    fastgate_base::executable::candidates(folder, &search, "rustc")
        .find(|at| fastgate_base::executable::is_executable(at))
}
