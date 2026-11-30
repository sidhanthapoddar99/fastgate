//! Bind a slot's prepare-only backing at its original recipe paths.

use super::{Staging, writable};
use crate::session::Request;
use fast_gate_config::JobId;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_process::sandbox::launch::writes::{self, Root};
use rustix::fs::{self, FileType, Mode, OFlags, RenameFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const STAMP: &str = "owned-prepare-cache-v1";
const DIR: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);

pub(super) fn mounts(req: &Request<'_>, step: &str) -> fast_gate_diag::Result<Vec<Root>> {
    let (dirs, files) = declared(req, step);
    if dirs.is_empty() && files.is_empty() {
        return Ok(Vec::new());
    }
    if !req.prepare_cache_leased {
        return Err(Diagnostic::error(
            &code::CANNOT_START,
            "the prepare has no exclusive cache lease",
        )
        .into());
    }
    let backing = owned(req.prepare_cache, req.root).map_err(|e| {
        Diagnostic::error(
            &code::CANNOT_START,
            format!("the prepare cache is unavailable: {e}"),
        )
    })?;
    let mut roots = Vec::with_capacity(dirs.len() + files.len());
    for relative in dirs {
        roots.push(Root::CacheDirectory {
            backing: writable(&backing, relative, writes::directory)?,
            path: req.root.join(relative),
        });
    }
    for relative in files {
        roots.push(Root::CacheFile {
            backing: writable(&backing, relative, writes::file)?,
            path: req.root.join(relative),
        });
    }
    Ok(roots)
}

fn declared<'a>(req: &'a Request<'_>, step: &str) -> (BTreeSet<&'a Path>, BTreeSet<&'a Path>) {
    if let Some(Staging::Produce {
        private,
        private_files,
        ..
    }) = req.staging
    {
        return (
            private.iter().map(PathBuf::as_path).collect(),
            private_files.iter().map(PathBuf::as_path).collect(),
        );
    }
    let needed = JobId::Step(step.to_owned());
    let mut dirs = BTreeSet::new();
    let mut files = BTreeSet::new();
    for target in req.targets {
        let Some(output) = req.config.runs[target].prepare_output.as_ref() else {
            continue;
        };
        let prepares = req.config.graph.leaves(target).is_some_and(|leaves| {
            leaves.iter().any(|leaf| {
                req.part
                    .is_none_or(|part| matches!(&leaf.id, JobId::Part { name, .. } if name == part))
                    && leaf.needs.contains(&needed)
            })
        });
        if prepares {
            dirs.extend(output.producer_private.iter().map(PathBuf::as_path));
            files.extend(output.producer_private_files.iter().map(PathBuf::as_path));
        }
    }
    (dirs, files)
}

fn owned(cache: &Path, checkout: &Path) -> io::Result<PathBuf> {
    let dir = fs::openat2(fs::CWD, cache, DIR, Mode::empty(), NO_LINKS)?;
    let name = prepare_cache_key(checkout)?;
    let path = cache.join(&name);
    match verify(&dir, &name) {
        Ok(()) => return Ok(path),
        Err(why) if why.kind() == io::ErrorKind::NotFound => {}
        Err(why) => return Err(why),
    }
    let fresh = tempfile::Builder::new()
        .prefix(".prepare-cache-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(cache)?;
    std::fs::write(fresh.path().join(STAMP), [])?;
    match fs::renameat_with(
        &dir,
        fresh.path().file_name().expect("the cache has a name"),
        &dir,
        &name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(why) => return Err(why.into()),
    }
    verify(dir, &name)?;
    Ok(path)
}

/// The queue lock and the backing must have the same checkout identity.
pub fn prepare_cache_key(checkout: &Path) -> io::Result<String> {
    let stat = std::fs::metadata(checkout)?;
    let mut hash = Sha256::new();
    hash.update(checkout.as_os_str().as_encoded_bytes());
    hash.update(stat.dev().to_le_bytes());
    hash.update(stat.ino().to_le_bytes());
    let key: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("{STAMP}-{key}"))
}

fn verify(parent: impl rustix::fd::AsFd, name: &str) -> io::Result<()> {
    let root = fs::openat2(
        parent,
        name,
        DIR,
        Mode::empty(),
        NO_LINKS | ResolveFlags::NO_XDEV,
    )?;
    let owner = rustix::process::geteuid().as_raw();
    let stamp = fs::openat(
        &root,
        STAMP,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|why| io::Error::other(format!("the prepare cache has no ownership stamp: {why}")))?;
    let stat = fs::fstat(&stamp)?;
    if fs::fstat(&root)?.st_mode & 0o077 != 0
        || fs::fstat(&root)?.st_uid != owner
        || stat.st_uid != owner
        || stat.st_nlink != 1
        || stat.st_size != 0
        || FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
    {
        return Err(io::Error::other("the prepare cache ownership changed"));
    }
    Ok(())
}
