//! Provider and alias identities come from the current filesystem, including each link hop.

use fast_gate_observe::{External, forbidden, probe};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    path::{Component, Path, PathBuf},
    time::Instant,
};

const IDENTITY_LIMIT: usize = 1024 * 1024;

pub(super) fn resolve(
    name: &str,
    provider: &fast_gate_config::keys::audit::External,
    until: Instant,
) -> Result<Vec<External>, String> {
    resolve_provider(name, provider, until).map_err(|why| format!("audit provider `{name}`: {why}"))
}

fn resolve_provider(
    name: &str,
    provider: &fast_gate_config::keys::audit::External,
    until: Instant,
) -> Result<Vec<External>, String> {
    let declared = Path::new(&provider.root);
    let root = binding(declared, until)?;
    let file = binding(
        &root
            .canonical
            .join(super::policy::relative(&provider.identity_file)?),
        until,
    )?;
    if !file.canonical.starts_with(&root.canonical) {
        return Err("identity file is outside its allowed root".into());
    }
    let base = digest(&(&root, &file, read_identity(&file.canonical, until)?))?;
    let mut external = vec![External {
        root: root.canonical.clone(),
        provider: name.to_owned(),
        identity: base.clone(),
    }];
    let aliases: BTreeSet<_> = std::iter::once(declared)
        .chain(provider.aliases.iter().map(Path::new))
        .filter(|alias| *alias != root.canonical)
        .collect();
    for alias in aliases {
        let target = binding(alias, until)?;
        if !target.canonical.starts_with(&root.canonical) {
            return Err("alias resolves outside its allowed root".into());
        }
        let key = super::digest(alias.as_os_str().as_encoded_bytes());
        external.push(External {
            root: alias.to_owned(),
            provider: format!("{name}:alias:{key}"),
            identity: digest(&(&base, alias, &target))?,
        });
    }
    Ok(external)
}

#[derive(Serialize)]
struct Binding {
    canonical: PathBuf,
    links: Vec<(PathBuf, PathBuf)>,
}

fn binding(original: &Path, until: Instant) -> Result<Binding, String> {
    if !original.is_absolute()
        || original == Path::new("/")
        || forbidden(original)
        || original
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err("expected a specific, nonsecret absolute path".into());
    }
    let mut path = original.to_owned();
    let mut links = Vec::new();
    for _ in 0..=40 {
        match walk(&path, until)? {
            Walk::Link { name, target, rest } => {
                path = name
                    .parent()
                    .ok_or("link has no parent")?
                    .join(&target)
                    .join(rest);
                links.push((name, target));
            }
            Walk::Done(resolved) => {
                available(until)?;
                let canonical = original.canonicalize().map_err(|e| e.to_string())?;
                if forbidden(&canonical) || resolved != canonical {
                    return Err("could not verify the path throughout link resolution".into());
                }
                return Ok(Binding { canonical, links });
            }
        }
    }
    Err("too many links in provider path".into())
}

enum Walk {
    Link {
        name: PathBuf,
        target: PathBuf,
        rest: PathBuf,
    },
    Done(PathBuf),
}

fn walk(path: &Path, until: Instant) -> Result<Walk, String> {
    let mut current = PathBuf::from("/");
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        match part {
            Component::ParentDir => {
                current.pop();
            }
            Component::Normal(name) => {
                current.push(name);
                if forbidden(&current) {
                    return Err("provider path traverses a protected path".into());
                }
                available(until)?;
                match fs::read_link(&current) {
                    Ok(target) => {
                        return Ok(Walk::Link {
                            name: current,
                            target,
                            rest: parts.collect(),
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            _ => {}
        }
    }
    Ok(Walk::Done(current))
}

fn read_identity(path: &Path, until: Instant) -> Result<String, String> {
    available(until)?;
    let descriptor = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|e| e.to_string())?;
    let file = File::from(descriptor);
    available(until)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("identity file is not a regular file".into());
    }
    available(until)?;
    let bytes =
        fast_gate_home::regular::read_from(file, IDENTITY_LIMIT).map_err(|e| format!("{e:?}"))?;
    Ok(super::digest(&bytes))
}

fn available(until: Instant) -> Result<(), String> {
    probe::remaining(until)
        .map(|_| ())
        .map_err(|why| super::verification::fault("provider verification", &why))
}

fn digest(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_vec(value)
        .map(|bytes| super::digest(&bytes))
        .map_err(|e| e.to_string())
}
