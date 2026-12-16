//! Extra evidence can only make an existing pass harder to reuse. The receipt
//! stores these reads beside the build inputs for the same two content checks.
use super::{BOUNDARY_READ, Diagnostic, Pending, Run, TargetReport};
use fastgate_cache::input::InputStamp;
use fastgate_reuse::watch::Reads;
use std::path::Path;

impl Run<'_> {
    pub(super) fn stamp_observed(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
        opened: Reads,
        ended: Option<(i64, i64)>,
    ) -> Result<(), String> {
        let root = pending.before.files.root();
        pending.outputs.rewritten.extend(
            opened
                .rewritten
                .iter()
                .filter_map(|path| path.strip_prefix(root).ok().map(Path::to_owned)),
        );
        let uncovered = pending
            .before
            .inputs
            .whole()
            .map_or(&[][..], |whole| whole.uncovered());
        let began =
            super::super::unix_time(pending.looked).ok_or("could not establish the run start")?;
        let mut first_ignored = None;
        let mut ignored_count = 0;
        for path in &opened.paths {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "unresolved read outside the checkout")?;
            let name =
                fastgate_base::path::slashes(relative).ok_or("the opened path is not UTF-8")?;
            let ignored = fastgate_workspace::boundary::default_ignored(&name)
                || super::starting::ignored_root(uncovered, relative);
            if ignored {
                first_ignored.get_or_insert(path);
                ignored_count += 1;
            } else if !self.in_lanes(&self.siblings, &name) {
                return Err(format!("boundary contradicted at `{name}`"));
            }
            let rewritten = opened.rewritten.contains(path);
            let cutoff = if rewritten || opened.generated.contains(path) {
                ended.ok_or("could not establish the end of observation")?
            } else {
                began
            };
            let prior = pending.outputs.files.remove(relative);
            pending
                .observed
                .push(stamp(root, relative, cutoff, prior, rewritten)?);
        }
        if self.loaded.project.warnings.ignored_read
            && let Some(first) = first_ignored
        {
            let name = first.strip_prefix(root).unwrap_or(first).display();
            let more = match ignored_count {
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
fn stamp(
    root: &Path,
    relative: &Path,
    cutoff: (i64, i64),
    prior: Option<(fastgate_base::fs::inspect::Identity, InputStamp)>,
    rewritten: bool,
) -> Result<InputStamp, String> {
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
    if rewritten && prior.is_none() {
        return Err(format!(
            "no starting digest for rewritten input `{}`. The next run will check it",
            relative.display()
        ));
    }
    let meta = inspect::metadata(root, relative)
        .ok()
        .flatten()
        .filter(|meta| meta.is_file())
        .ok_or_else(failed)?;
    let before = Identity::from_path(&path, &meta).map_err(|_| failed())?;
    if before.changed().is_none_or(|time| time >= cutoff) {
        return Err(failed());
    }
    if let Some((revision, stamp)) = &prior
        && revision == &before
    {
        return Ok(stamp.clone());
    }
    let (stamp, digest) = InputStamp::compiled_file(path.clone()).map_err(|_| failed())?;
    if rewritten && !prior.is_some_and(|(_, start)| start == stamp) {
        return Err(failed());
    }
    if digest.is_none() || Identity::of_plain_file(&path).as_ref() != Some(&before) {
        return Err(failed());
    }
    Ok(stamp)
}
