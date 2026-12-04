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

mod accounts;

const OUTPUTS: &str = "fastgate-producer";
const ARTIFACTS: [&str; 2] = ["cargo-target", "cargo-build"];
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const RESOLVE: ResolveFlags = ResolveFlags::NO_XDEV.union(ResolveFlags::NO_SYMLINKS);

type Identity = (u64, u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ancestor {
    directory: Identity,
    owner: u32,
    group: u32,
    mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ancestors {
    checkout: Ancestor,
    target: Ancestor,
    outputs: Identity,
}

enum GroupProof<'a> {
    Live(&'a mut dyn FnMut(u32, u32) -> io::Result<()>),
    Bound(&'a Ancestors),
}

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
    ancestors: Ancestors,
    generation: GenerationIdentity,
    artifacts: [GenerationIdentity; 2],
}

impl RustProducerDirectory {
    /// The recorded child reopens the directory already verified and locked by its parent.
    fn reopen(&self, root: &Path) -> Result<Folder, String> {
        self.verify_location(root).map_err(|why| why.to_string())?;
        Folder::reopen_claim(&self.path(), self.generation.directory)
    }

    pub(crate) fn verify(&self, root: &Path) -> io::Result<()> {
        self.verified(root, GroupProof::Bound(&self.ancestors))
            .map(drop)
    }

    /// Reopen the exact output directories from the scheduler's verified claim.
    pub(crate) fn reopen_artifacts(&self, root: &Path) -> Result<[Folder; 2], String> {
        let generation = self.reopen(root)?;
        let [target, build] = ARTIFACTS.map(|name| generation.path().join(name));
        Ok([
            Folder::reopen_claim(&target, self.artifacts[0].directory)?,
            Folder::reopen_claim(&build, self.artifacts[1].directory)?,
        ])
    }

    fn verified(&self, root: &Path, proof: GroupProof<'_>) -> io::Result<(OwnedFd, OwnedFd)> {
        self.verify_location(root)?;
        let (parent, ancestors) = parent(&self.checkout, false, proof)?;
        let directory = subdir(&parent, self.name.as_str())?;
        if ancestors != self.ancestors || generation_identity(&directory)? != self.generation {
            return Err(Errno::STALE.into());
        }
        for (name, expected) in ARTIFACTS.into_iter().zip(&self.artifacts) {
            let live = subdir(&directory, name)?;
            if generation_identity(&live)? != *expected {
                return Err(Errno::STALE.into());
            }
        }
        Ok((parent, directory))
    }

    fn artifact_paths(&self) -> [PathBuf; 2] {
        let generation = self.path();
        ARTIFACTS.map(|name| generation.join(name))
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
        Self::claim_with(checkout, name, &mut accounts::prove)
    }

    fn claim_with(
        checkout: PathBuf,
        name: String,
        group: &mut dyn FnMut(u32, u32) -> io::Result<()>,
    ) -> io::Result<Self> {
        let (parent, ancestors) = parent(&checkout, true, GroupProof::Live(group))?;
        generation_identity(&parent)?;
        fs::mkdirat(&parent, name.as_str(), Mode::RWXU)?;
        let directory = subdir(&parent, name.as_str())?;
        let generation = generation_identity(&directory)?;
        let artifacts = claim_artifacts(&directory).inspect_err(|_| {
            let _ = clear_generation(&parent, &directory, &name, &generation);
        })?;
        Self::lock(
            RustProducerDirectory {
                checkout,
                name,
                ancestors,
                generation,
                artifacts,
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
        let (parent, directory) = token.verified(&root, GroupProof::Live(&mut accounts::prove))?;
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

    /// Returns the live Cargo target and build directories, in that order, while held.
    pub fn artifact_paths(&self) -> io::Result<[PathBuf; 2]> {
        self.token
            .verified(&self.token.checkout, GroupProof::Live(&mut accounts::prove))?;
        Ok(self.token.artifact_paths())
    }

    pub fn handoff(&self) {
        self.transferred.store(true, Ordering::Relaxed);
    }

    fn clear(&self) -> io::Result<()> {
        clear_generation(
            &self.parent,
            &self.directory,
            &self.token.name,
            &self.token.generation,
        )
    }
}

fn claim_artifacts(directory: &OwnedFd) -> io::Result<[GenerationIdentity; 2]> {
    let claim = |name| {
        fs::mkdirat(directory, name, Mode::RWXU)?;
        generation_identity(&subdir(directory, name)?)
    };
    Ok([claim(ARTIFACTS[0])?, claim(ARTIFACTS[1])?])
}

fn clear_generation(
    parent: &OwnedFd,
    held: &OwnedFd,
    name: &str,
    expected: &GenerationIdentity,
) -> io::Result<()> {
    let directory = subdir(parent, name)?;
    if generation_identity(&directory)? != *expected {
        return Err(Errno::STALE.into());
    }
    clear_files(held, 0)?;
    fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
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

fn parent(
    checkout: &Path,
    create: bool,
    mut proof: GroupProof<'_>,
) -> io::Result<(OwnedFd, Ancestors)> {
    if checkout.canonicalize()? != checkout {
        return Err(Errno::INVAL.into());
    }
    let root = fs::open(checkout, DIRECTORY, Mode::empty())?;
    let mut proved_group = None;
    let checkout = ancestor(&root)?;
    prove_ancestor(&checkout, &mut proof, &mut proved_group, |expected| {
        &expected.checkout
    })?;
    if fs::fstatfs(&root)?.f_type == 0x0102_1994 {
        return Err(io::Error::other(
            "the checkout's Cargo producer directory is RAM-backed",
        ));
    }
    let target = child(&root, "target", create)?;
    let target_id = ancestor(&target)?;
    prove_ancestor(&target_id, &mut proof, &mut proved_group, |expected| {
        &expected.target
    })?;
    let parent = child(&target, OUTPUTS, create)?;
    let outputs = private_identity(&parent)?;
    Ok((
        parent,
        Ancestors {
            checkout,
            target: target_id,
            outputs,
        },
    ))
}

fn ancestor(directory: &OwnedFd) -> io::Result<Ancestor> {
    let st = fs::fstat(directory)?;
    if st.st_uid != rustix::process::geteuid().as_raw()
        || (st.st_mode & 0o002 != 0 && st.st_mode & 0o1000 == 0)
    {
        return Err(Errno::PERM.into());
    }
    if st.st_mode & 0o020 != 0 {
        accounts::no_acl(directory)?;
    }
    Ok(Ancestor {
        directory: (st.st_dev, st.st_ino),
        owner: st.st_uid,
        group: st.st_gid,
        mode: st.st_mode,
    })
}

fn prove_ancestor(
    directory: &Ancestor,
    proof: &mut GroupProof<'_>,
    proved_group: &mut Option<u32>,
    bound: impl FnOnce(&Ancestors) -> &Ancestor,
) -> io::Result<()> {
    match proof {
        GroupProof::Live(lookup)
            if directory.mode & 0o020 != 0 && *proved_group != Some(directory.group) =>
        {
            lookup(directory.owner, directory.group)?;
            *proved_group = Some(directory.group);
            Ok(())
        }
        GroupProof::Bound(expected) if bound(expected) != directory => Err(Errno::STALE.into()),
        _ => Ok(()),
    }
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

fn private_identity(directory: &OwnedFd) -> io::Result<Identity> {
    let st = fs::fstat(directory)?;
    if st.st_uid != rustix::process::geteuid().as_raw() || st.st_mode & 0o077 != 0 {
        return Err(Errno::PERM.into());
    }
    Ok((st.st_dev, st.st_ino))
}

fn generation_identity(directory: &OwnedFd) -> io::Result<GenerationIdentity> {
    let id = private_identity(directory)?;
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
