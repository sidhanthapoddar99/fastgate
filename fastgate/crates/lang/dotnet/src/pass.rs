//! What a pass of a .NET target depends on beside the checkout's own files: the SDK and the
//! runtimes that are installed, and the settings that the build reads above the checkout and in the
//! user's home. No program is asked, so a run that reuses a pass starts none.

use crate::AFTER_SDK;
use crate::project::{is, is_project};
use crate::sdk;
use fastgate_run::language::{Fact, PassInputs};
use std::collections::BTreeMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// What the build and the compiler read in every folder above a project.
const ABOVE: [&str; 9] = [
    "global.json",
    "Directory.Build.props",
    "Directory.Build.targets",
    "Directory.Build.rsp",
    "Directory.Packages.props",
    "Directory.Solution.props",
    "Directory.Solution.targets",
    ".editorconfig",
    ".globalconfig",
];
/// NuGet's settings may hold a password, so they count by size and time and are never opened.
const NUGET_ABOVE: [&str; 3] = ["nuget.config", "NuGet.config", "NuGet.Config"];
/// Where NuGet keeps a user's settings and a machine's, each below the folder a variable names.
const NUGET: [(&str, &str); 6] = [
    ("DOTNET_CLI_HOME", ".nuget/NuGet/NuGet.Config"),
    ("HOME", ".nuget/NuGet/NuGet.Config"),
    ("HOME", ".nuget/config"),
    ("HOME", ".config/NuGet/NuGet.Config"),
    ("APPDATA", "NuGet/NuGet.Config"),
    ("ProgramFiles(x86)", "NuGet/Config"),
];
/// The folders of an installation whose entries name the versions in it.
const INSTALLED: [&str; 4] = ["sdk", "host/fxr", "shared", "packs"];
/// Folders that hold no project of the checkout.
const SKIPPED: [&str; 5] = ["bin", "obj", "artifacts", "node_modules", ".git"];

/// What a pass of the target in `root` depends on beside its files. `cwd` is the folder the target
/// starts in, from which a relative entry of its `PATH` leads.
pub(crate) fn inputs(
    root: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<PassInputs, String> {
    inputs_on(root, cwd, env, cfg!(windows))
}

/// [`inputs`] with the names of `env` compared as Windows compares them when `windows` is set, so a
/// test on any host can read a map the way Windows does.
fn inputs_on(
    root: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    windows: bool,
) -> Result<PassInputs, String> {
    let get = |name: &str| fastgate_base::env::lookup_on(env, name, windows).map(str::to_owned);
    let (program, install) = sdk::installed(cwd, &get)
        .ok_or("the `dotnet` that PATH finds lies in no SDK folder, so its version is not known")?;
    let mut inputs = PassInputs {
        folders: vec![root.to_owned()],
        files: vec![program],
        ..PassInputs::default()
    };
    let other = get("DOTNET_ROOT").map(PathBuf::from);
    let other = other.filter(|other| *other != install && other.is_dir());
    for install in [Some(install), other].into_iter().flatten() {
        versions(&install, &mut inputs.facts)?;
    }
    for folder in root.ancestors().skip(1) {
        let present = ABOVE.iter().map(|name| folder.join(name));
        inputs.files.extend(present.filter(|file| file.is_file()));
        for name in NUGET_ABOVE {
            unopened(&folder.join(name), &mut inputs.facts);
        }
    }
    for (variable, file) in NUGET {
        if let Some(home) = get(variable).filter(|home| !home.is_empty()) {
            unopened(&Path::new(&home).join(file), &mut inputs.facts);
        }
    }
    unopened(Path::new("/etc/opt/NuGet/Config"), &mut inputs.facts);
    let imported = after_sdk(get(AFTER_SDK).unwrap_or_default(), &mut inputs)?;
    pinned(root, &inputs.files, &imported)?;
    Ok(inputs)
}

/// The files that the variable `files` names, which the build reads at the end of each project:
/// the content of each one, and each one that is not there yet as absent, so its arrival counts
/// too. Returns those that are there. A name the build resolves itself cannot be keyed: a relative
/// one, a wildcard, a property `$(…)`, an item list `@(…)` or an escape such as `%3B`.
fn after_sdk(files: String, inputs: &mut PassInputs) -> Result<Vec<PathBuf>, String> {
    let names = files
        .split(';')
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let mut present = Vec::new();
    for name in names {
        let path = Path::new(name);
        let resolved = name.contains(['*', '?', '$', '@', '%']);
        if !path.is_absolute() || resolved || fastgate_base::forbidden(path) {
            return Err(format!("{AFTER_SDK} names `{name}`, which no key can hold"));
        }
        match path.metadata() {
            Ok(meta) if meta.is_file() => present.push(path.to_owned()),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
                let name = format!("{AFTER_SDK} {name}");
                inputs.facts.push(Fact::plain(name, "absent"));
            }
            _ => return Err(format!("{AFTER_SDK} names `{name}`, which is not a file")),
        }
    }
    inputs.files.extend(present.iter().cloned());
    Ok(present)
}

/// The versions installed in `install`, by the entries and the times of the folders that list them.
fn versions(install: &Path, facts: &mut Vec<Fact>) -> Result<(), String> {
    let mut lists: Vec<PathBuf> = INSTALLED.map(|name| install.join(name)).into();
    while let Some(list) = lists.pop() {
        // An installation of runtimes alone has no SDKs.
        if !list.is_dir() {
            continue;
        }
        let unread = |e: std::io::Error| format!("{}: {e}", list.display());
        let mut held = Vec::new();
        for entry in std::fs::read_dir(&list).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let when = stamp(&entry.metadata().map_err(unread)?);
            held.push(format!("{} {when}", entry.file_name().to_string_lossy()));
            // `shared` and `packs` hold one folder of versions for each of their frameworks.
            if list.parent() == Some(install) && entry.path().is_dir() && !list.ends_with("sdk") {
                lists.push(entry.path());
            }
        }
        held.sort();
        facts.push(Fact::plain(list.display().to_string(), held.join("\n")));
    }
    facts.sort();
    Ok(())
}

fn stamp(meta: &Metadata) -> String {
    let time = meta.modified().ok();
    let time = time.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    format!("{} {}", meta.len(), time.unwrap_or_default().as_nanos())
}

fn unopened(file: &Path, facts: &mut Vec<Fact>) {
    if let Ok(meta) = file.metadata() {
        facts.push(Fact::plain(file.display().to_string(), stamp(&meta)));
    }
}

/// A floating version takes the newest package there is on the day of its restore, unless each
/// project has a lock file. The build reads each of `imported` whatever its name.
fn pinned(root: &Path, above: &[PathBuf], imported: &[PathBuf]) -> Result<(), String> {
    let mut floating = None;
    let mut unlocked = None;
    let mut folders = vec![root.to_owned()];
    let mut files = above.to_vec();
    while let Some(folder) = folders.pop() {
        let unread = |e: std::io::Error| format!("{}: {e}", folder.display());
        for entry in std::fs::read_dir(&folder).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let skipped = SKIPPED.iter().any(|name| entry.file_name() == *name);
            match entry.file_type().map_err(unread)? {
                kind if kind.is_dir() && !skipped => folders.push(entry.path()),
                kind if kind.is_dir() => {}
                _ => files.push(entry.path()),
            }
        }
    }
    files.sort();
    for file in files {
        if is_project(&file) && !file.with_file_name("packages.lock.json").is_file() {
            unlocked.get_or_insert(file.clone());
        } else if !is_project(&file)
            && !is(&file, &["props", "targets"])
            && !imported.contains(&file)
        {
            continue;
        }
        let text = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        if let Some(version) = float(&String::from_utf8_lossy(&text)) {
            floating.get_or_insert((version, file));
        }
    }
    match (floating, unlocked) {
        (Some((version, file)), Some(project)) => Err(format!(
            "{} asks for the version `{version}`, which can be another one tomorrow, and {} has \
             no packages.lock.json beside it",
            file.display(),
            project.display()
        )),
        _ => Ok(()),
    }
}

/// The first value in a project file that is a version with a `*`, such as `1.2.*` or `[1.0,*)`.
fn float(text: &str) -> Option<String> {
    let version = |value: &&str| {
        let mut words = value.split('-');
        let number = words.next().unwrap_or_default();
        let starts = value.starts_with(|c: char| c.is_ascii_digit() || "[(*".contains(c));
        let numbers = |c: char| c.is_ascii_digit() || "[](),.* ".contains(c);
        // `**` and `*.*` name files.
        let files = value.contains("**") || value.contains("*.");
        value.contains('*') && starts && !files && number.chars().all(numbers)
    };
    let mut values = text.split(['"', '\'', '<', '>']).map(str::trim);
    values.find(version).map(str::to_owned)
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests;
