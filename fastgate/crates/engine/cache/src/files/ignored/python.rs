//! The packages that a Python finds, by what their installer wrote down. A package that a person
//! edits in place keeps the key, as one in `node_modules` does. Code that lies outside both the
//! environment and the checkout has no sign at all, so it means a fresh run.

use super::packages::{Packages, names, read};
use crate::files::seen::Look;
use crate::files::stamp::{Stamp, refused, refused_outside, unreadable};
use crate::files::{Files, Stop};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The file that makes a folder a virtual environment.
pub(super) const CONFIG: &str = "pyvenv.cfg";

/// The environment in `home`, the same for two checkouts that installed the same packages.
pub(super) fn environment(look: &Look, home: &Path, found: &mut Packages) -> Result<(), Stop> {
    let shown = home.to_string_lossy().into_owned();
    let config = found.file(look, format!("{shown}/{CONFIG}"), |bytes| {
        let text = portable(look, bytes);
        let shared = text.lines().any(|line| {
            let (name, value) = line.split_once('=').unwrap_or_default();
            name.trim() == "include-system-site-packages" && value.trim() != "false"
        });
        Ok((text.into_bytes(), shared))
    })?;
    match config {
        None => return Err(refused(&shown, "is no Python environment")),
        Some(true) => {
            let why = "is a Python environment that also reads the system's packages";
            return Err(refused(&shown, why));
        }
        Some(false) => {}
    }
    for site in environment_sites(look, &shown)? {
        for entry in names(look, &site)? {
            // A package that was copied here has no list, so its name alone says that it is there.
            if entry.name != "__pycache__" {
                found.name(format!("{site}/{}", entry.name));
            }
            package(look, (home, &site), &entry.name, found)?;
        }
    }
    Ok(())
}

pub(super) fn environment_sites(look: &Look, shown: &str) -> Result<Vec<String>, Stop> {
    let mut sites = vec![format!("{shown}/Lib/site-packages")];
    for python in names(look, &format!("{shown}/lib"))? {
        if python.name.starts_with("python") || python.name.starts_with("pypy") {
            sites.push(format!("{shown}/lib/{}/site-packages", python.name));
        }
    }
    Ok(sites)
}

/// Startup hooks and plugin entry points can import a checkout file before any test
/// does. The installed package digest alone says nothing about what those hooks load.
pub(super) fn plain(look: &Look, home: &Path) -> Result<bool, Stop> {
    let mut known = false;
    for site in environment_sites(look, &home.to_string_lossy())? {
        for entry in names(look, &site)? {
            if std::time::Instant::now() >= look.until {
                return Ok(false);
            }
            let lower = entry.name.to_ascii_lowercase();
            if entry.link
                || placed(&lower)
                || lower.starts_with("sitecustomize")
                || lower.starts_with("usercustomize")
                || lower.ends_with(".egg-info")
            {
                return Ok(false);
            }
            if lower.ends_with(".dist-info") {
                known = true;
                let path = format!("{site}/{}/entry_points.txt", entry.name);
                if !plain_entry_points(look, &path) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(known)
}

fn plain_entry_points(look: &Look, path: &str) -> bool {
    let path = look.root.join(path);
    match path.symlink_metadata() {
        Err(why) => return why.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) if !meta.is_file() => return false,
        Ok(_) => {}
    }
    let Ok(real) = fastgate_base::path::canonical(&path) else {
        return false;
    };
    if fastgate_base::forbidden(&path) || fastgate_base::forbidden(&real) {
        return false;
    }
    let Ok(Some(bytes)) = fastgate_base::fs::regular::read(&real, 1 << 20) else {
        return false;
    };
    std::str::from_utf8(&bytes).is_ok_and(|text| !text.to_ascii_lowercase().contains("pytest11"))
}

/// What a Python outside any environment finds. A system's package manager writes no list of its
/// own here, so each entry counts by its name and time.
pub(super) fn system(
    look: &Look,
    programs: &[PathBuf],
    user: Option<&Path>,
    found: &mut Packages,
) -> Result<(), Stop> {
    let homes = programs.iter().filter_map(|program| {
        let folder = program.parent()?;
        Some(if folder.ends_with("bin") {
            folder.parent()?
        } else {
            folder
        })
    });
    let mut homes: BTreeSet<&Path> = homes.chain(user).collect();
    if homes.contains(Path::new("/usr")) {
        homes.insert(Path::new("/usr/local"));
    }
    let mut sites = 0;
    for home in homes {
        for site in sites_of(look, home)? {
            sites += 1;
            let shown = site.to_string_lossy().into_owned();
            for entry in names(look, &shown)? {
                let path = format!("{shown}/{}", entry.name);
                let stamp = Stamp::at(Path::new(&path)).map_err(|why| unreadable(&path, &why))?;
                let state = stamp.map(|(_, stamp)| stamp.unopened()).unwrap_or_default();
                found.content.insert(path, state);
                if placed(&entry.name) {
                    package(look, (home, &shown), &entry.name, found)?;
                }
            }
        }
    }
    match sites {
        0 => Err(refused(
            "python",
            "has no package folder that fastgate knows",
        )),
        _ => Ok(()),
    }
}

/// The package folders of the Pythons in `home`.
fn sites_of(look: &Look, home: &Path) -> Result<Vec<PathBuf>, Stop> {
    let mut folders = vec![home.join("Lib")];
    for lib in ["lib", "lib64"].map(|lib| home.join(lib)) {
        let versions = names(look, &lib.to_string_lossy())?.into_iter();
        let versions = versions.filter(|entry| entry.name.starts_with("python"));
        folders.extend(versions.map(|entry| lib.join(entry.name)));
    }
    let sites = folders
        .iter()
        .flat_map(|folder| ["site-packages", "dist-packages"].map(|site| folder.join(site)));
    Ok(sites.filter(|site| site.is_dir()).collect())
}

/// What one entry of a site folder says about a package, if anything.
fn package(
    look: &Look,
    (home, site): (&Path, &str),
    name: &str,
    found: &mut Packages,
) -> Result<(), Stop> {
    let path = format!("{site}/{name}");
    if placed(name) {
        let text = |bytes: &[u8]| Ok((portable(look, bytes).into_bytes(), bytes.to_vec()));
        let bytes = found.file(look, path.clone(), text)?.unwrap_or_default();
        let led = led_to(&String::from_utf8_lossy(&bytes), Path::new(site));
        found.led.extend(stays(look, home, &path, led)?);
        return Ok(());
    }
    if name.ends_with(".egg-info") {
        return Err(refused(&path, "does not list the files of its package"));
    }
    // A module that lies there on its own is in no package's list.
    if name.ends_with(".py") {
        return found.bytes(look, path).map(drop);
    }
    if !name.ends_with(".dist-info") {
        return Ok(());
    }
    found.name(path.clone());
    found.file(look, format!("{path}/RECORD"), |bytes| {
        Ok((installed_files(&portable(look, bytes)).into_bytes(), ()))
    })?;
    let origin = found.file(look, format!("{path}/direct_url.json"), |bytes| {
        Ok((portable(look, bytes).into_bytes(), edited(bytes)))
    })?;
    let package = plain_name(name.split('-').next().unwrap_or(name));
    let folders = stays(look, home, &path, origin.flatten())?;
    // The checkout's top holds more than one package.
    let folders = folders.into_iter().filter(|at| at.parent().is_some());
    let members = folders.map(|at| (package.clone(), at));
    found.members.extend(members);
    Ok(())
}

/// Where a manifest leads that names a package used where it lies: to its modules, as a link would
/// beside the manifest and in the modules the manifest is for. The packages of a workspace share an
/// environment, so being there does not say who uses one.
pub(super) fn named(
    look: &Look,
    files: &Files,
    Packages { members, led, .. }: &Packages,
) -> Result<Vec<(PathBuf, PathBuf)>, Stop> {
    let ends = members.iter().flat_map(|(name, folder)| {
        let own = led.iter().filter(move |led| led.starts_with(folder));
        let whole = own.clone().next().is_none().then_some(folder);
        own.chain(whole).map(move |to| (name, folder, to))
    });
    let mut links = Vec::new();
    let manifests = files.paths().filter(|at| at.ends_with("pyproject.toml"));
    for manifest in manifests.filter(|_| !members.is_empty()) {
        let Some((bytes, _)) = read(look, &manifest.to_string_lossy())? else {
            continue;
        };
        let text = plain_name(&String::from_utf8_lossy(&bytes));
        let words = text.split(|c: char| !c.is_alphanumeric() && c != '-');
        let words: BTreeSet<&str> = words.collect();
        let beside = manifest.with_file_name("");
        let own = ends.clone().filter(|(_, folder, _)| beside == **folder);
        let from: Vec<_> = own.map(|(_, _, to)| to).chain([&beside]).collect();
        for (name, folder, to) in ends.clone() {
            if words.contains(name.as_str()) && !manifest.starts_with(folder) {
                links.extend(from.iter().map(|at| (at.join(name).join(to), to.clone())));
            }
        }
    }
    Ok(links)
}

/// A package's name as every spelling of it reads.
fn plain_name(name: &str) -> String {
    name.to_lowercase().replace(['_', '.'], "-")
}

/// Files that lead Python to a package outside the environment. They hold the checkout's path.
fn placed(name: &str) -> bool {
    name.ends_with(".pth") || name.ends_with(".egg-link") || name.starts_with("__editable__")
}

/// The folders that the text of such a file leads to: a line that is a path, and a path between
/// quotes in a line of code. A line of code read as a path leads to nothing.
fn led_to(text: &str, site: &Path) -> Vec<PathBuf> {
    let lines = text.lines().map(str::trim);
    let lines = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    let lines = lines.filter(|line| Path::new(line).is_absolute() || site.join(line).exists());
    let quoted = text.split(['"', '\'']).map(Path::new);
    let quoted = quoted.filter(|path| path.is_absolute() && path.parent().is_some());
    let quoted = quoted.filter(|path| path.exists()).map(Path::to_owned);
    lines.map(|line| site.join(line)).chain(quoted).collect()
}

/// The folder of a package whose code is used where it lies.
fn edited(origin: &[u8]) -> Option<PathBuf> {
    let origin: serde_json::Value = serde_json::from_slice(origin).ok()?;
    if origin["dir_info"]["editable"] != true {
        return None;
    }
    let url = origin["url"].as_str().unwrap_or_default();
    let path = url.strip_prefix("file://").unwrap_or(url);
    Some(unquoted(if cfg!(windows) {
        path.trim_start_matches('/')
    } else {
        path
    }))
}

/// The path of a file URL, where `%20` stands for a space.
fn unquoted(path: &str) -> PathBuf {
    let (bytes, mut out, mut at) = (path.as_bytes(), Vec::new(), 0);
    while let Some(&byte) = bytes.get(at) {
        let code = bytes.get(at + 1..at + 3).filter(|_| byte == b'%');
        let code = code.and_then(|code| std::str::from_utf8(code).ok());
        let code = code.and_then(|code| u8::from_str_radix(code, 16).ok());
        out.push(code.unwrap_or(byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    PathBuf::from(String::from_utf8_lossy(&out).into_owned())
}

/// Those of the folders `led` that lie in the checkout, by path from its top. An error when one
/// lies outside it and the environment `home`.
fn stays(
    look: &Look,
    home: &Path,
    path: &str,
    led: impl IntoIterator<Item = PathBuf>,
) -> Result<Vec<PathBuf>, Stop> {
    let real = |path: &Path| fastgate_base::path::canonical(path).unwrap_or(path.to_owned());
    let home = real(&look.root.join(home));
    let led = led.into_iter().map(|folder| real(&folder));
    let led = led.filter(|folder| !folder.starts_with(&home));
    let own = led.map(|folder| match folder.strip_prefix(&look.root) {
        Ok(own) => Ok(own.to_owned()),
        Err(_) => Err(refused_outside(path, "leads to", &folder)),
    });
    own.collect()
}

/// The lines of a `RECORD`, without the hash of each file whose bytes hold the checkout's path or
/// the time of its install: start scripts outside the site folder, and the files that say where a
/// package came from. Those that matter are read on their own.
fn installed_files(record: &str) -> String {
    let mut lines: Vec<&str> = record
        .lines()
        .map(|line| {
            let file = line
                .rsplitn(3, ',')
                .last()
                .unwrap_or(line)
                .trim_matches('"');
            let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
            let local = file.starts_with("..")
                || file.starts_with("<checkout>")
                || matches!(name, "direct_url.json" | "uv_cache.json")
                || name.ends_with(".pyc")
                || placed(name);
            if local { file } else { line }
        })
        .collect();
    lines.sort_unstable();
    lines.join("\n")
}

/// The text with the checkout's path replaced, so it reads the same in every worktree. A longer
/// name that only begins like the checkout's is another path and stays.
fn portable(look: &Look, bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let root = look.root.to_string_lossy();
    let mut parts = text.split(root.as_ref());
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let whole = part
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric() && !"-_.".contains(next));
        out.push_str(if whole { "<checkout>" } else { &root });
        out.push_str(part);
    }
    out
}
