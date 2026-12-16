//! Extra evidence can only make an existing pass harder to reuse. The receipt
//! stores these reads beside the build inputs for the same two content checks.
use super::{BOUNDARY_READ, Diagnostic, Pending, Run, TargetReport};
use fastgate_cache::input::InputStamp;
use fastgate_reuse::watch::Reads;
use std::path::Path;

impl Run<'_> {
    pub(super) fn stamp_ignored(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
        opened: Reads,
        ended: Option<(i64, i64)>,
    ) -> Result<(), String> {
        let Some(first) = opened.paths.first() else {
            return Ok(());
        };
        let root = pending.before.files.root();
        let uncovered = pending
            .before
            .inputs
            .whole()
            .map_or(&[][..], |whole| whole.uncovered());
        let began =
            super::super::unix_time(pending.looked).ok_or("could not establish the run start")?;
        for path in &opened.paths {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "unresolved read outside the checkout")?;
            let name =
                fastgate_base::path::slashes(relative).ok_or("the opened path is not UTF-8")?;
            let ignored = fastgate_workspace::boundary::default_ignored(&name)
                || relative.ancestors().any(|parent| {
                    uncovered
                        .binary_search_by(|p| p.as_path().cmp(parent))
                        .is_ok()
                });
            if !ignored {
                return Err(format!("boundary contradicted at `{name}`"));
            }
            let cutoff = if opened.generated.contains(path) {
                ended.ok_or("could not establish the end of observation")?
            } else {
                began
            };
            pending.observed.push(stamp(root, relative, cutoff)?);
        }
        if self.loaded.project.warnings.ignored_read {
            let name = first.strip_prefix(root).unwrap_or(first).display();
            let more = match opened.paths.len() {
                1 => String::new(),
                n => format!(" and {} more", n - 1),
            };
            let text = format!(
                "The pass for `{}` will check the contents of ignored input `{name}`{more}. Declare inputs with `include` or `reads` for change selection.",
                target.name
            );
            self.wrong.push(Diagnostic::warning(
                &BOUNDARY_READ,
                crate::session::run_redactor(&self.loaded.config, None).apply(&text),
            ));
        }
        Ok(())
    }
}

/// A directory watch can name an unexpected child without a prior file digest.
/// Verify its identity and change time around the one read that supplies the stamp.
fn stamp(root: &Path, relative: &Path, cutoff: (i64, i64)) -> Result<InputStamp, String> {
    use fastgate_base::fs::inspect::{self, Identity};
    if fastgate_base::forbidden(relative) {
        return Err("a private ignored input cannot be recorded".into());
    }
    let path = root.join(relative);
    let failed = || {
        format!(
            "ignored input `{}` changed during the command or could not be checked",
            relative.display()
        )
    };
    let meta = inspect::metadata(root, relative)
        .ok()
        .flatten()
        .filter(|meta| meta.is_file())
        .ok_or_else(failed)?;
    let before = Identity::from_path(&path, &meta).map_err(|_| failed())?;
    if before.changed().is_none_or(|time| time >= cutoff) {
        return Err(failed());
    }
    let (stamp, digest) = InputStamp::compiled_file(path.clone()).map_err(|_| failed())?;
    if digest.is_none() || Identity::of_plain_file(&path).as_ref() != Some(&before) {
        return Err(failed());
    }
    Ok(stamp)
}
