//! What a person is told about the watch on ignored files: each line names the file and the
//! config line that settles it.

use super::observed::{BOUND, Stamped};
use crate::session::run_redactor;
use crate::verdict_cache::Run;
use fastgate_diag::{
    Diagnostic,
    codes::{
        config::{BOUNDARY_READ, UNWATCHED_FOLDER},
        run::RUN_WRITES_INPUT,
    },
};
use fastgate_reuse::observe::Gap;
use std::path::Path;

impl Run<'_> {
    /// One warning per run for what could not be watched. It never keeps a pass from being stored.
    pub(super) fn warn_gaps(&mut self, gaps: &[Gap]) {
        let said = self.wrong.iter().any(|d| d.code.id == UNWATCHED_FOLDER.id);
        if said || !self.loaded.project.warnings.unwatched_folder {
            return;
        }
        if let Some(text) = gaps_text(gaps) {
            self.warn(&UNWATCHED_FOLDER, &text);
        }
    }

    /// A test read `path`, an ignored file that changed during the run, so the run stores no pass.
    pub(super) fn warn_changed(&mut self, target: &str, path: &Path, name: &str) {
        let shown = path.display();
        let mut text = format!(
            "`{shown}` changed while `{target}` ran, after a test read it, and Git ignores it, so \
             the pass is not stored and the next run starts `{target}` again."
        );
        if let Some(offer) = self.rewrites_line([path], 0) {
            text.push_str(&format!(
                " If `{target}` is the only program that writes it during its run, commit these \
                 lines in {}:\n[target.{target}]\n{}\n",
                self.config_of(target),
                offer.line
            ));
            if let Some(note) = offer.note {
                text.push_str(&format!("{note}."));
            }
        }
        text.push_str(&format!(
            " If it is a cache and no test reads what an earlier run left there, add `{name}` to \
             `[cache] exclude`"
        ));
        self.warn(&RUN_WRITES_INPUT, &text);
    }

    /// The pass of `target` now checks ignored files a test opened.
    pub(super) fn warn_stamped(&mut self, target: &str, stamped: &Stamped) {
        if !self.loaded.project.warnings.ignored_read {
            return;
        }
        let first = stamped.first.display();
        let own = stamped.first.strip_prefix(&self.place.repo.prefix);
        let own = own.map_or(first.to_string(), |own| own.display().to_string());
        let mut text = match stamped.count + stamped.private.len() + stamped.left_out {
            1 => format!(
                "The pass for `{target}` now checks ignored file `{first}`, which a test opened."
            ),
            n => format!(
                "The pass for `{target}` now checks ignored file `{first}` and {} more, which a \
                 test opened.",
                n - 1
            ),
        };
        text.push_str(&format!(
            " If tests read it, add `include = [\"{own}\"]` to its boundary; if it is a cache, \
             add `{}` to `[cache] exclude`.",
            stamped.name
        ));
        if let Some(private) = stamped.private.first() {
            text.push_str(&format!(
                " fastgate never reads `{}`, so a change to it does not start `{target}` again.",
                private.display()
            ));
        }
        if stamped.left_out > 0 {
            text.push_str(&format!(
                " {} opened files past the first {} or {} MiB are not checked, so a change to \
                 them does not start `{target}` again.",
                stamped.left_out,
                BOUND.files,
                BOUND.bytes >> 20
            ));
        }
        self.warn(&BOUNDARY_READ, &text);
    }

    fn warn(&mut self, code: &'static fastgate_diag::Code, text: &str) {
        let shown = run_redactor(&self.loaded.config, None).apply(text);
        self.wrong.push(Diagnostic::warning(code, shown));
    }
}

/// The text of the one warning for `gaps`, naming the first cause.
pub(super) fn gaps_text(gaps: &[Gap]) -> Option<String> {
    let first = gaps.first()?;
    let more = match gaps.len() {
        1 => String::new(),
        n => format!(" ({} more)", n - 1),
    };
    Some(format!(
        "Not every ignored file a test may read was watched: {first}{more}. A pass stored now \
         does not check those files; name the ones tests read in `include`."
    ))
}
