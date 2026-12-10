//! A build folder for a tool that writes artifacts while it checks: one per checkout folder, in
//! the home's lint cache and outside the source tree, so the checkout scan sees only inputs.

use super::Ctx;
use fastgate_diag::Diagnostic;
use fastgate_store::{Area, CacheShare, Home};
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
    let home = Home::open(&fastgate_store::locate()?)?;
    let id = ctx.control.project.ok_or(BuildDirFault::NoProject)?;
    let (_, _written) = home.cache_dir(CacheShare::Lint, id)?;
    let dir = home
        .path(Area::Cache)
        .join(id.folder_name())
        .join(CacheShare::Lint.name())
        .join(name);
    let _ = fastgate_store::entry_dir(&dir)?;
    let dir = fastgate_base::path::canonical(&dir).map_err(|_| BuildDirFault::Unresolved)?;
    if dir.starts_with(ctx.root) {
        return Err(BuildDirFault::InsideCheckout);
    }
    Ok(dir)
}
