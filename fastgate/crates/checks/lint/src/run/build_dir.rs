//! A build folder for a tool that writes artifacts while it checks: one per checkout folder, in
//! the home's lint cache and outside the source tree, so the checkout scan sees only inputs.

use super::Ctx;
use fastgate_diag::Diagnostic;
use fastgate_store::{CacheShare, Home};
use std::path::PathBuf;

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

/// The physical path of the folder `name` in the project's lint cache, made when missing.
pub fn build_dir(ctx: &Ctx<'_>, name: &str) -> Result<PathBuf, BuildDirFault> {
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
    let dir = cache.join(name);
    let _ = fastgate_store::entry_dir(&dir)?;
    let dir = fastgate_base::path::canonical(&dir).map_err(|_| BuildDirFault::Unresolved)?;
    if dir.starts_with(ctx.root) {
        return Err(BuildDirFault::InsideCheckout);
    }
    Ok(dir)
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
