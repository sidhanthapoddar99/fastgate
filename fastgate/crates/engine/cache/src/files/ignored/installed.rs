//! What a package manager wrote down about the packages it installed. A package that a person
//! edits inside its installed folder keeps the key: reading every installed file on every run
//! would cost more than it finds.

use super::super::Stop;
use super::super::seen::Look;
use super::super::stamp::{refused, sealed, unreadable};
use super::Digests;
use fastgate_base::forbidden;
use fastgate_base::fs::{file::is_absent, regular};
use std::path::Path;
use std::{fs, io};

const LARGEST: usize = 256 << 20;

/// Files that npm, pnpm and Yarn leave in `node_modules`. pnpm's `.modules.yaml` is not one of
/// them, because it holds a time and the path of the machine's own store.
const NODE: &[&str] = &[
    ".package-lock.json",
    ".pnpm/lock.yaml",
    ".yarn-integrity",
    ".yarn-state.yml",
];
/// Folders in `node_modules` that a tool generates from the project's own files.
const GENERATED: &str = ".prisma";
const VENDOR: &[&str] = &["modules.txt", "composer/installed.json"];

/// The packages in a `node_modules`. The generated folders in it are added to `built`.
pub(super) fn node(look: &Look, path: &str, built: &mut Vec<String>) -> Result<Digests, Stop> {
    let mut found = markers(look, path, NODE)?;
    let mut homes = vec![path.to_owned()];
    // pnpm keeps each package, with what is generated beside it, in a folder of its own.
    for package in names(look, &format!("{path}/.pnpm"))? {
        if package.starts_with("@prisma+client@") {
            homes.push(format!("{path}/.pnpm/{package}/node_modules"));
        }
    }
    let generated = homes.iter().map(|home| format!("{home}/{GENERATED}"));
    built.extend(generated.filter(|path| look.root.join(path).is_dir()));
    if found.is_empty() {
        let mut packages = Vec::new();
        for name in names(look, path)? {
            if name.starts_with('@') {
                let scoped = names(look, &format!("{path}/{name}"))?;
                packages.extend(scoped.into_iter().map(|scoped| format!("{name}/{scoped}")));
            } else if !name.starts_with('.') {
                packages.push(name);
            }
        }
        // Bun names the packages that other packages need only here.
        let nested = names(look, &format!("{path}/.bun"))?;
        for package in packages {
            let manifest = format!("{path}/{package}/package.json");
            let version = read(look, &manifest)?.map_or(Ok([0; 32]), |bytes| version(&bytes));
            let version = version.map_err(|()| refused(&manifest, "is not JSON"))?;
            found.insert(format!("{path}/{package}"), version);
        }
        for package in nested {
            found.insert(format!("{path}/.bun/{package}"), [0; 32]);
        }
    }
    Ok(found)
}

fn version(manifest: &[u8]) -> Result<[u8; 32], ()> {
    let manifest: serde_json::Value = serde_json::from_slice(manifest).map_err(|_| ())?;
    let version = manifest.get("version").and_then(|version| version.as_str());
    Ok(sealed(&[version.unwrap_or_default().as_bytes()]))
}

pub(super) fn vendor(look: &Look, path: &str) -> Result<Digests, Stop> {
    markers(look, path, VENDOR)
}

fn markers(look: &Look, path: &str, markers: &[&str]) -> Result<Digests, Stop> {
    let mut found = Digests::new();
    for marker in markers {
        let path = format!("{path}/{marker}");
        if let Some(bytes) = read(look, &path)? {
            found.insert(path, sealed(&[&bytes]));
        }
    }
    Ok(found)
}

/// The packages in a virtual environment, the same for two checkouts that installed the same ones.
pub(super) fn python(look: &Look, path: &str) -> Result<Digests, Stop> {
    let mut found = Digests::new();
    let config = format!("{path}/pyvenv.cfg");
    let Some(bytes) = read(look, &config)? else {
        return Ok(found);
    };
    found.insert(config, sealed(&[portable(look, &bytes).as_bytes()]));
    let mut sites = vec![format!("{path}/Lib/site-packages")];
    for python in names(look, &format!("{path}/lib"))? {
        if python.starts_with("python") || python.starts_with("pypy") {
            sites.push(format!("{path}/lib/{python}/site-packages"));
        }
    }
    for site in sites {
        for name in names(look, &site)? {
            found.extend(python_package(look, &format!("{site}/{name}"), &name)?);
        }
    }
    Ok(found)
}

/// What one entry of a site folder says about a package, if anything.
fn python_package(look: &Look, entry: &str, name: &str) -> Result<Digests, Stop> {
    let mut found = Digests::new();
    if name.ends_with(".dist-info") || name.ends_with(".egg-info") {
        found.insert(entry.into(), [0; 32]);
        for (file, record) in [("RECORD", true), ("direct_url.json", false)] {
            let file = format!("{entry}/{file}");
            if let Some(bytes) = read(look, &file)? {
                let text = portable(look, &bytes);
                let text = if record { installed_files(&text) } else { text };
                found.insert(file, sealed(&[text.as_bytes()]));
            }
        }
    } else if placed(name)
        && let Some(bytes) = read(look, entry)?
    {
        found.insert(entry.into(), sealed(&[portable(look, &bytes).as_bytes()]));
    }
    Ok(found)
}

/// Files that lead Python to a package outside the environment. They hold the checkout's path.
fn placed(name: &str) -> bool {
    name.ends_with(".pth") || name.ends_with(".egg-link") || name.starts_with("__editable__")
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

/// The names in a folder, sorted, or none when it is not there.
fn names(look: &Look, path: &str) -> Result<Vec<String>, Stop> {
    let failed = |why: io::Error| unreadable(path, &why);
    let entries = match fs::read_dir(look.root.join(path)) {
        Ok(entries) => entries,
        Err(why) if is_absent(&why) => return Ok(Vec::new()),
        Err(why) => return Err(failed(why)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry.map_err(failed)?.file_name().into_string();
        names.push(name.map_err(|_| refused(path, "holds a name that is not UTF-8"))?);
    }
    names.sort_unstable();
    Ok(names)
}

/// The bytes of a file that may be a link into a package store, or `None` when nothing is there.
fn read(look: &Look, path: &str) -> Result<Option<Vec<u8>>, Stop> {
    if std::time::Instant::now() >= look.until {
        return Err(Stop::Late);
    }
    let real = match fastgate_base::path::canonical(look.root.join(path)) {
        Ok(real) => real,
        Err(why) if is_absent(&why) => return Ok(None),
        Err(why) => return Err(unreadable(path, &why)),
    };
    if forbidden(Path::new(path)) || forbidden(&real) {
        return Err(refused(path, "leads to a file that may hold credentials"));
    }
    match regular::read(&real, LARGEST) {
        Ok(bytes) => Ok(bytes),
        Err(regular::Refused::Failed(why)) => Err(unreadable(path, &why)),
        Err(regular::Refused::NotRegular(what)) => Err(refused(path, &format!("is {what}"))),
        Err(regular::Refused::TooLong) => Err(refused(path, "is too long")),
    }
}
