//! The checkout-owned disk generation for a fresh recorded Rust build.

use super::Folder;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FlockOperation, Mode, OFlags, ResolveFlags, StatxFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const OUTPUTS: &str = "fastgate-producer";
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const RESOLVE: ResolveFlags = ResolveFlags::NO_XDEV.union(ResolveFlags::NO_SYMLINKS);

type Identity = (u64, u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerationIdentity {
    directory: Identity,
    created: (i64, u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RustProducerDirectory {
    checkout: PathBuf,
    name: String,
    ancestors: [Identity; 3],
    generation: GenerationIdentity,
}

impl RustProducerDirectory {
    /// The recorded child reopens the directory already verified and locked by its parent.
    pub(crate) fn reopen(&self, root: &Path) -> Result<Folder, String> {
        self.verify_location(root).map_err(|why| why.to_string())?;
        Folder::reopen_claim(&self.path(), self.generation.directory)
    }

    pub(crate) fn verify(&self, root: &Path) -> io::Result<()> {
        self.verified(root).map(drop)
    }

    fn verified(&self, root: &Path) -> io::Result<(OwnedFd, OwnedFd)> {
        self.verify_location(root)?;
        let (parent, ancestors) = parent(&self.checkout, false)?;
        let directory = subdir(&parent, self.name.as_str())?;
        if ancestors != self.ancestors || generation_identity(&directory)? != self.generation {
            return Err(Errno::STALE.into());
        }
        Ok((parent, directory))
    }

    fn path(&self) -> PathBuf {
        self.checkout.join("target").join(OUTPUTS).join(&self.name)
    }

    fn verify_location(&self, root: &Path) -> io::Result<()> {
        if !valid_name(&self.name) || !root.canonicalize()?.starts_with(&self.checkout) {
            return Err(Errno::INVAL.into());
        }
        Ok(())
    }
}

/// Hold the live generation until the scheduler retires or the coordinator consumes its proof.
#[derive(Debug)]
pub struct RustProducerLease {
    token: RustProducerDirectory,
    parent: OwnedFd,
    directory: OwnedFd,
    transferred: AtomicBool,
}

impl RustProducerLease {
    pub(crate) fn claim(root: &Path, target: &str) -> io::Result<Self> {
        let mut repo = fastgate_git::Repo::open(root).map_err(|why| io::Error::other(why.cause))?;
        let checkout = repo.top.clone();
        repo.prefix.clear();
        if !repo
            .ignores("target/")
            .map_err(|why| io::Error::other(why.cause))?
        {
            return Err(io::Error::other(
                "Git does not ignore the checkout's target directory",
            ));
        }
        let root = root.canonicalize()?;
        let project = root.strip_prefix(&checkout).map_err(io::Error::other)?;
        Self::claim_named(checkout, producer_name(project, target))
    }

    fn claim_named(checkout: PathBuf, name: String) -> io::Result<Self> {
        let (parent, ancestors) = parent(&checkout, true)?;
        generation_identity(&parent)?;
        fs::mkdirat(&parent, name.as_str(), Mode::RWXU)?;
        let directory = subdir(&parent, name.as_str())?;
        let generation = generation_identity(&directory)?;
        Self::lock(
            RustProducerDirectory {
                checkout,
                name,
                ancestors,
                generation,
            },
            parent,
            directory,
        )
    }

    pub fn receive_retired(
        root: &Path,
        target: &str,
        token: &RustProducerDirectory,
    ) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let project = root
            .strip_prefix(&token.checkout)
            .map_err(io::Error::other)?;
        if token.name != producer_name(project, target) {
            return Err(Errno::STALE.into());
        }
        let (parent, directory) = token.verified(&root)?;
        Self::lock(token.clone(), parent, directory)
    }

    fn lock(token: RustProducerDirectory, parent: OwnedFd, directory: OwnedFd) -> io::Result<Self> {
        fs::flock(&directory, FlockOperation::NonBlockingLockExclusive)?;
        Ok(Self {
            token,
            parent,
            directory,
            transferred: AtomicBool::new(false),
        })
    }

    pub(crate) fn token(&self) -> &RustProducerDirectory {
        &self.token
    }

    pub fn handoff(&self) {
        self.transferred.store(true, Ordering::Relaxed);
    }

    fn clear(&self) -> io::Result<()> {
        let directory = subdir(&self.parent, self.token.name.as_str())?;
        if generation_identity(&directory)? != self.token.generation {
            return Err(Errno::STALE.into());
        }
        clear_files(&self.directory, 0)?;
        fs::unlinkat(&self.parent, self.token.name.as_str(), AtFlags::REMOVEDIR)?;
        Ok(())
    }
}

impl Drop for RustProducerLease {
    fn drop(&mut self) {
        if !self.transferred.load(Ordering::Relaxed)
            && let Err(why) = self.clear()
        {
            eprintln!("Rust producer generation could not retire: {why}");
        }
    }
}

fn parent(checkout: &Path, create: bool) -> io::Result<(OwnedFd, [Identity; 3])> {
    if checkout.canonicalize()? != checkout {
        return Err(Errno::INVAL.into());
    }
    let root = fs::open(checkout, DIRECTORY, Mode::empty())?;
    let checkout = check(&root, false)?;
    if fs::fstatfs(&root)?.f_type == 0x0102_1994 {
        return Err(io::Error::other(
            "the checkout's Cargo producer directory is RAM-backed",
        ));
    }
    let target = child(&root, "target", create)?;
    let target_id = check(&target, false)?;
    let parent = child(&target, OUTPUTS, create)?;
    let parent_id = check(&parent, true)?;
    Ok((parent, [checkout, target_id, parent_id]))
}

fn child(parent: &OwnedFd, name: &str, create: bool) -> io::Result<OwnedFd> {
    if create {
        match fs::mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(why) => return Err(why.into()),
        }
    }
    Ok(subdir(parent, name)?)
}

fn subdir(parent: &OwnedFd, name: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
    fs::openat2(parent, name, DIRECTORY, Mode::empty(), RESOLVE)
}

fn check(directory: &OwnedFd, private: bool) -> io::Result<Identity> {
    let st = fs::fstat(directory)?;
    let denied = if private { 0o077 } else { 0o022 };
    if st.st_uid != rustix::process::geteuid().as_raw() || st.st_mode & denied != 0 {
        return Err(Errno::PERM.into());
    }
    Ok((st.st_dev, st.st_ino))
}

fn generation_identity(directory: &OwnedFd) -> io::Result<GenerationIdentity> {
    let id = check(directory, true)?;
    let meta = fs::statx(directory, "", AtFlags::EMPTY_PATH, StatxFlags::BTIME)?;
    if meta.stx_mask & StatxFlags::BTIME.bits() == 0 {
        return Err(io::Error::other(
            "the Cargo generation has no birth identity",
        ));
    }
    Ok(GenerationIdentity {
        directory: id,
        created: (meta.stx_btime.tv_sec, meta.stx_btime.tv_nsec),
    })
}

fn valid_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn producer_name(project: &Path, target: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"fastgate Rust producer\0");
    hash.update(project.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(target.as_bytes());
    let mut name = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(name, "{byte:02x}").expect("writing to a String cannot fail");
    }
    name
}

fn clear_files(directory: &OwnedFd, depth: u32) -> io::Result<()> {
    if depth > 128 {
        return Err(io::Error::other(
            "the Cargo generation has too many nested directories",
        ));
    }
    for entry in Dir::read_from(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if !matches!(name.to_bytes(), b"." | b"..") {
            unlink_child(directory, name, depth)?;
        }
    }
    Ok(())
}

fn unlink_child(directory: &OwnedFd, name: &CStr, depth: u32) -> io::Result<()> {
    let flags = match subdir(directory, name) {
        Ok(child) => {
            clear_files(&child, depth + 1)?;
            AtFlags::REMOVEDIR
        }
        Err(Errno::NOTDIR | Errno::LOOP) => AtFlags::empty(),
        Err(Errno::NOENT) => return Ok(()),
        Err(why) => return Err(why.into()),
    };
    fs::unlinkat(directory, name, flags)?;
    Ok(())
}

#[cfg(test)]
mod tests;
