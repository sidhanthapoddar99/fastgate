//! Find ordinary Cargo output directories that a checkout owns.

use super::{Report, files};
use std::io;
use std::path::{Path, PathBuf};

/// Conventional output locations inside a checkout. The sweep still requires Cargo layout proof.
pub(super) fn checkout_targets(root: &Path, report: &mut Report) -> Vec<PathBuf> {
    let mut paths = vec![root.join("target")];
    let apps = root.join("apps");
    if let Err(error) = app_targets(&apps, &mut paths, report)
        && error.kind() != io::ErrorKind::NotFound
    {
        report.skip(&apps, error);
    }
    paths.retain(|path| path.symlink_metadata().is_ok());
    paths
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
