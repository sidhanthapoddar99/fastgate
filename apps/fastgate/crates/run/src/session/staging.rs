//! The sealed write boundary for a local prepare step.

use super::Request;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_process::sandbox::launch::writes::Root;
use std::path::PathBuf;

pub(super) fn constrain_prepare(
    launcher: crate::process::Launcher,
    req: &Request<'_>,
    step: &str,
) -> fastgate_diag::Result<crate::process::Launcher> {
    let (roots, temporary) = write_roots(req)?;
    let step = &req.config.steps[step];
    let declared = step
        .inputs
        .iter()
        .chain(&step.outputs)
        .flat_map(|path| [path.declared.clone(), PathBuf::from(&path.glob)])
        .collect();
    Ok(launcher.with_write_boundary(declared, roots, temporary, req.dir))
}

fn write_roots(req: &Request<'_>) -> fastgate_diag::Result<(Vec<Root>, PathBuf)> {
    let temporary = if std::env::var_os("FG_TEMP_CONTROL").is_some() {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .ok_or_else(|| {
                Diagnostic::error(
                    &code::CANNOT_START,
                    "the queue did not supply its private temporary directory",
                )
            })?
    } else {
        req.scratch.staging()
    };
    Ok((
        vec![
            Root::Directory(req.scratch.path().to_owned()),
            Root::Directory(temporary.clone()),
        ],
        temporary,
    ))
}
