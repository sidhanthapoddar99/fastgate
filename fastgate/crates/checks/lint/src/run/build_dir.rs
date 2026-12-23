//! The folders for what a tool writes while it checks: in the home's lint cache and outside the
//! source tree, so the checkout scan sees only inputs. What belongs to one checkout lies in one
//! folder of the checkout's own, so that all of it goes when the checkout is gone.

use super::Ctx;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::upkeep;
use fastgate_diag::Diagnostic;
use fastgate_store::{CacheShare, Home};
use fastgate_workspace::check::Unit;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// What the name of a checkout's folder starts with.
pub(super) const CHECKOUT: &str = "checkout";

/// Why a unit has no build folder.
#[derive(Debug)]
pub enum BuildDirFault {
    /// The run has no project ID to name the folder by.
    NoProject,
    /// The home or its cache could not be opened or made.
    Home(Box<Diagnostic>),
    /// The folder could not be resolved to its physical path.
    Unresolved,
    /// The folder resolved inside the checkout.
    InsideCheckout,
}

impl From<Box<Diagnostic>> for BuildDirFault {
    fn from(fault: Box<Diagnostic>) -> Self {
        Self::Home(fault)
    }
}

/// The folder of the checkout in the project's lint cache. No cleanup removes it while this lives.
pub struct CheckoutDir {
    dir: PathBuf,
    _held: FileLock,
}

impl CheckoutDir {
    pub fn open(ctx: &Ctx<'_>) -> Result<Self, BuildDirFault> {
        let dir = located(ctx, &keyed(CHECKOUT, ctx.root))?;
        let held = upkeep::share(&dir, ctx.root)
            .map_err(|why| fastgate_base::fs::io_fault(&dir, "held", &why))?;
        let dir = outside(ctx, &dir)?;
        Ok(Self { dir, _held: held })
    }

    /// The physical path of the folder `name` there, made when missing.
    pub fn folder(&self, name: &str) -> Result<PathBuf, BuildDirFault> {
        let dir = self.dir.join(name);
        let _ = fastgate_store::entry_dir(&dir)?;
        Ok(dir)
    }
}

/// The physical path of the folder `name` in the project's lint cache, made when missing.
pub(crate) fn build_dir(ctx: &Ctx<'_>, name: &str) -> Result<PathBuf, BuildDirFault> {
    let dir = located(ctx, name)?;
    let _ = fastgate_store::entry_dir(&dir)?;
    outside(ctx, &dir)
}

/// The physical path of `dir`, when it is outside the checkout.
fn outside(ctx: &Ctx<'_>, dir: &Path) -> Result<PathBuf, BuildDirFault> {
    let dir = fastgate_base::path::canonical(dir).map_err(|_| BuildDirFault::Unresolved)?;
    if dir.starts_with(ctx.root) {
        return Err(BuildDirFault::InsideCheckout);
    }
    Ok(dir)
}

/// Where the folder `name` is in the project's lint cache, made or not.
pub(crate) fn located(ctx: &Ctx<'_>, name: &str) -> Result<PathBuf, BuildDirFault> {
    let standalone;
    let home = match ctx.control.home {
        Some(home) => home,
        None => {
            standalone = Home::open(&fastgate_store::locate()?)?;
            &standalone
        }
    };
    let id = ctx.control.project.ok_or(BuildDirFault::NoProject)?;
    let (cache, _) = home.cache_dir(CacheShare::Lint, id)?;
    Ok(cache.join(name))
}

/// The name `<what>-<key>` of the folder for `place`.
pub fn keyed(what: &str, place: &Path) -> String {
    name(
        what,
        Sha256::new_with_prefix(place.as_os_str().as_encoded_bytes()),
    )
}

/// The name `<what>-<key>` of a folder one unit keeps in the home, keyed by `place` and the unit's
/// name. bun-check and mypy key their state by the checkout's folder, as the state belongs to one
/// checkout's files; a skipped-files hint keys by the unit's root in the project, so every checkout
/// shares it.
pub(crate) fn unit_folder(unit: &Unit, what: &str, place: &Path) -> String {
    let key = Sha256::new_with_prefix(place.as_os_str().as_encoded_bytes());
    name(what, key.chain_update([0]).chain_update(&unit.name))
}

fn name(what: &str, key: Sha256) -> String {
    let key = fastgate_base::hex::encode(&key.finalize()[..16]);
    format!("{what}-{key}")
}

/// A name no other call of this process or another has.
pub(crate) fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{next}", std::process::id())
}

#[test]
fn a_unit_uses_the_commands_open_home_and_keeps_builds_outside_the_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::fixture(temp.path().join("home"));
    let project = fastgate_store::ProjectId::explicit("fixture").unwrap();
    let checkout = temp.path().join("checkout");
    let ctx = Ctx {
        root: &checkout,
        project_files: &[],
        threads: 1,
        limit: std::time::Duration::ZERO,
        control: super::Control {
            home: Some(&home),
            project: Some(&project),
            ..Default::default()
        },
    };
    let dir = build_dir(&ctx, "unit").unwrap();
    let (cache, _) = home.cache_dir(CacheShare::Lint, &project).unwrap();
    assert_eq!(dir, cache.join("unit"));
    assert!(dir.is_dir());
    let inside = Ctx {
        root: home.root(),
        ..ctx
    };
    assert!(matches!(
        build_dir(&inside, "unit"),
        Err(BuildDirFault::InsideCheckout)
    ));
}
