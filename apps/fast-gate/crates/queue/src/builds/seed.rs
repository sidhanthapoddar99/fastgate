//! Place complete third-party Cargo units while both build directories are quiescent.

mod files;
mod unit;

use self::files::{DIRECTORY, child_dir, directories, open_root};
use super::tree::{CargoLocks, open_at};
use rustix::fd::OwnedFd;
use rustix::fs::{self, RenameFlags};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::Instant;

/// Sources represented in a workspace lockfile. A name can have both kinds.
#[derive(Default)]
pub struct Sources {
    pub registry: bool,
    pub git: bool,
}

pub struct Match<'a> {
    pub packages: &'a BTreeMap<String, Sources>,
    pub cargo_home: &'a Path,
    /// Cargo's hash of the running compiler's verbose version.
    pub compiler: u64,
    /// The active compiler's archive writer was verified to replace the existing inode.
    pub link_archives: bool,
    pub deadline: Instant,
}

#[derive(Default)]
pub struct Placed {
    pub units: usize,
    pub linked: usize,
    pub copied: usize,
}

const BUILD: &str = "debug/build";

/// Seed the Cargo 1.100 per-unit debug layout. The caller derives both roots from the
/// actual Cargo invocation and checks that the workspaces have the same lockfile.
pub fn place(
    donor: &Path,
    checkout: &Path,
    receiver: &Path,
    matches: &Match<'_>,
) -> io::Result<Placed> {
    let source = open_root(donor, false)?;
    let out = open_root(receiver, true)?;
    let old = fs::fstat(&source)?;
    let new = fs::fstat(&out)?;
    if (old.st_dev, old.st_ino) == (new.st_dev, new.st_ino) {
        return Err(Errno::INVAL.into());
    }
    let old_profile = open_at(&source, Path::new("debug"), DIRECTORY)?;
    let old_build = open_at(&source, Path::new(BUILD), DIRECTORY)?;
    let _old_lock = CargoLocks::profile(&old_profile, false)?;
    let new_profile = child_dir(&out, "debug")?;
    let _new_lock = CargoLocks::profile(&new_profile, true)?;
    let new_build = child_dir(&new_profile, "build")?;
    let paths = unit::Paths::new(donor, checkout, receiver)?;
    Ok(packages(&old_build, &new_build, &paths, matches))
}

fn packages(
    donor: &OwnedFd,
    receiver: &OwnedFd,
    paths: &unit::Paths<'_>,
    matches: &Match<'_>,
) -> Placed {
    let mut budget = files::Budget::new(matches.deadline);
    let mut placed = Placed::default();
    for (name, source) in matches.packages {
        if budget.check().is_err() {
            break;
        }
        let Ok(old) = open_at(donor, Path::new(name), DIRECTORY) else {
            continue;
        };
        let Ok(new) = child_dir(receiver, name) else {
            continue;
        };
        let package = unit::Package {
            name,
            source,
            paths,
            matches,
        };
        package_units(&old, &new, &package, &mut budget, &mut placed);
    }
    placed
}

fn package_units(
    donor: &OwnedFd,
    receiver: &OwnedFd,
    package: &unit::Package<'_>,
    budget: &mut files::Budget,
    placed: &mut Placed,
) {
    let Ok(hashes) = directories(donor) else {
        return;
    };
    if !hashes
        .iter()
        .any(|hash| unit::short_hash(hash) && missing(receiver, hash))
    {
        return;
    }
    let (mut scripts, mut builds) = (Vec::new(), BTreeSet::new());
    for hash in hashes {
        if budget.check().is_err() {
            return;
        }
        let Ok(unit) = package.unit(donor, &hash) else {
            continue;
        };
        if unit.script_dependencies().is_some() {
            scripts.push((hash, unit));
        } else {
            if let Some(fingerprint) = unit.build_script() {
                builds.insert(fingerprint);
            }
            publish(&unit, receiver, &hash, budget, placed);
        }
    }
    for (hash, script) in scripts {
        // Cargo can also list other packages' run scripts. Prove this package's own compiler unit.
        if script
            .script_dependencies()
            .is_some_and(|ids| ids.iter().filter(|id| builds.contains(*id)).take(2).count() == 1)
        {
            publish(&script, receiver, &hash, budget, placed);
        }
    }
}

fn missing(parent: &OwnedFd, name: &str) -> bool {
    matches!(
        fs::statat(parent, name, fs::AtFlags::SYMLINK_NOFOLLOW),
        Err(Errno::NOENT)
    )
}

fn publish(
    unit: &unit::Unit<'_>,
    receiver: &OwnedFd,
    hash: &str,
    budget: &mut files::Budget,
    placed: &mut Placed,
) {
    if budget.check().is_err() || !missing(receiver, hash) {
        return;
    }
    let Ok((temp, tallies)) = unit.stage(receiver, budget) else {
        return;
    };
    let Some(name) = temp.path().file_name() else {
        return;
    };
    if fs::renameat_with(receiver, name, receiver, hash, RenameFlags::NOREPLACE).is_ok() {
        let _ = temp.keep();
        placed.units += 1;
        placed.linked += tallies.linked;
        placed.copied += tallies.copied;
    }
}

/// A sibling RAM namespace whose bucket cannot be evicted or reassigned while it is read.
pub struct IdleDonor {
    pub directory: std::path::PathBuf,
    _pin: super::disk::CachePin,
}

pub fn idle_donor(cache: &Path, checkout: &Path) -> io::Result<IdleDonor> {
    use super::{NAME, disk, tree};
    use fast_gate_home::ProjectId;

    let catalogue = cache.parent().and_then(Path::parent).ok_or(Errno::INVAL)?;
    let uid = rustix::process::geteuid().as_raw();
    if ![NAME.to_owned(), format!("fastgate-{NAME}-{uid}")]
        .iter()
        .any(|name| {
            catalogue
                .file_name()
                .is_some_and(|actual| actual == name.as_str())
        })
    {
        return Err(Errno::INVAL.into());
    }
    let key = ProjectId::from_git_common_dir(checkout).folder_name();
    let bucket = catalogue.join(key);
    let pin = disk::pin(&bucket)?;
    let opened = tree::Bucket::open(&bucket)?;
    disk::verify_pin(&opened, &pin)?;
    let boot = crate::store::boot_id().map_err(|fault| super::diagnostic(*fault))?;
    let record = disk::entry_at(&opened, &bucket, boot)?;
    if record.checkout != checkout
        || super::Identity::of(&checkout.metadata()?) != record.checkout_identity
    {
        return Err(Errno::STALE.into());
    }
    Ok(IdleDonor {
        directory: bucket.join(disk::PAYLOAD),
        _pin: pin,
    })
}
