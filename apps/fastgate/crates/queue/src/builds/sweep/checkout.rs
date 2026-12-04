//! Find the Cargo output directories a checkout owns, including retained test builds.

use super::super::tree::identity;
use super::{Report, files};
use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{self, Mode};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

const PREFIX: &str = "fastgate-build-";
pub(super) const RETAINED_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by fastgate.\n";
const OWNER_ONLY: Mode = Mode::RWXU;

/// A stable Cargo build directory under the checkout's measured build tree.
pub fn retained_build_dir(checkout: &Path, workspace_output_key: &str) -> io::Result<PathBuf> {
    let name = format!("{PREFIX}{workspace_output_key}");
    if !retained_name(OsStr::new(&name)) {
        return Err(io::Error::other(
            "the retained build directory key is invalid",
        ));
    }
    let root = files::root(checkout)?;
    if fs::fstatfs(&root)?.f_type == 0x0102_1994 {
        return Err(io::Error::other(
            "the checkout's target directory is RAM-backed",
        ));
    }
    let target = make_child(&root, OsStr::new("target"))?;
    let build = make_child(&target, OsStr::new(&name))?;
    let path = checkout.join("target").join(name);
    ensure_tag(&build, &path)?;
    Ok(path)
}

fn make_child(parent: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    match fs::mkdirat(parent, name, OWNER_ONLY) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => files::open_dir(parent, name),
        Err(error) => Err(error.into()),
    }
}

fn ensure_tag(dir: &OwnedFd, path: &Path) -> io::Result<()> {
    match files::cache_tag(dir, path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Several targets in one run may claim the same workspace together.
            let tag =
                PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join("CACHEDIR.TAG");
            let _ = fastgate_home::atomic::create_new(&tag, RETAINED_TAG)
                .map_err(|error| io::Error::other(error.cause))?;
            Ok(())
        }
        result => result.map(|_| ()),
    }?;
    if !retained_tag(dir, path)? {
        return Err(io::Error::other("no retained Cargo build signature"));
    }
    if identity(&fs::fstat(dir)?) != identity(&fs::fstat(files::root(path)?)?) {
        return Err(rustix::io::Errno::STALE.into());
    }
    Ok(())
}

fn retained_tag(dir: &OwnedFd, path: &Path) -> io::Result<bool> {
    Ok(files::cache_tag(dir, path)? == RETAINED_TAG)
}

fn retained_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(PREFIX))
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(super) fn retained_path(path: &Path) -> bool {
    path.file_name().is_some_and(retained_name)
        && path.parent().and_then(Path::file_name) == Some(OsStr::new("target"))
}

/// Find test scratch under the checkout's existing retained Cargo build roots without writing.
pub fn retained_cargo_scratch(checkout: &Path) -> io::Result<Vec<PathBuf>> {
    let root = files::root(checkout)?;
    let target = files::open_dir(&root, OsStr::new("target"))?;
    Ok(files::directories(&target)?
        .into_iter()
        .filter(|name| retained_name(name))
        .filter_map(|name| {
            let path = checkout.join("target").join(&name);
            let build = files::open_dir(&target, &name).ok()?;
            retained_tag(&build, &path).ok()?.then(|| path.join("tmp"))
        })
        .collect())
}

pub(super) fn retained_profile(profile: &OwnedFd, path: &Path) -> io::Result<bool> {
    let Some(build) = path.ancestors().skip(1).take(2).find(|p| retained_path(p)) else {
        return Ok(false);
    };
    let root = files::root(build)?;
    if !retained_tag(&root, build)? {
        return Ok(false);
    }
    let relative = path.strip_prefix(build).map_err(io::Error::other)?;
    let published = relative
        .iter()
        .try_fold(root, |dir, name| files::open_dir(&dir, name))?;
    if identity(&fs::fstat(profile)?) != identity(&fs::fstat(&published)?) {
        return Err(rustix::io::Errno::STALE.into());
    }
    Ok(true)
}

/// Conventional output locations inside a checkout. The sweep still requires Cargo layout proof.
pub(super) fn checkout_targets(root: &Path, report: &mut Report) -> Vec<PathBuf> {
    let target = root.join("target");
    let mut paths = retained_targets(&target);
    if paths.is_empty() {
        paths.push(target);
    }
    paths.push(root.join("tools/parity/target"));
    let apps = root.join("apps");
    if let Err(error) = app_targets(&apps, &mut paths, report)
        && error.kind() != io::ErrorKind::NotFound
    {
        report.skip(&apps, error);
    }
    paths.retain(|path| path.symlink_metadata().is_ok());
    paths
}

fn retained_targets(target: &Path) -> Vec<PathBuf> {
    // A tagged parent already reaches its retained profiles through the Cargo layout walk.
    if files::target(target).is_ok() {
        return Vec::new();
    }
    files::root(target)
        .and_then(|dir| files::directories(&dir))
        .unwrap_or_default()
        .into_iter()
        .filter(|name| retained_name(name))
        .map(|name| target.join(name))
        .collect()
}

fn app_targets(apps: &Path, paths: &mut Vec<PathBuf>, report: &mut Report) -> io::Result<()> {
    let dir = files::root(apps)?;
    for name in files::directories(&dir)? {
        let app = apps.join(&name);
        let target = app.join("target");
        if target.symlink_metadata().is_ok() {
            match files::open_dir(&dir, &name) {
                Ok(_) => paths.push(target),
                Err(error) => report.skip(&app, error),
            }
        }
    }
    Ok(())
}
