//! What a person is told about the watch on ignored files: each line names the file and the
//! config line that settles it.

use super::observed::{BOUND, Stamped};
use crate::process::redact::Redactor;
use crate::verdict_cache::Run;
use fastgate_diag::{
    Diagnostic,
    codes::{
        config::{BOUNDARY_READ, UNWATCHED_FOLDER},
        run::RUN_WRITES_INPUT,
    },
};
use fastgate_reuse::observe::Gap;
use fastgate_workspace::config::FastIgnore;
use std::path::Path;

impl Run<'_> {
    /// One warning per run for what could not be watched. It never keeps a pass from being stored.
    pub(super) fn warn_gaps(&mut self, gaps: &[Gap]) {
        let said = self.wrong.iter().any(|d| d.code.id == UNWATCHED_FOLDER.id);
        if said || !self.loaded.project.warnings.unwatched_folder {
            return;
        }
        if let Some(text) = gaps_text(gaps, &self.place.repo.top, self.redactor()) {
            self.warn(&UNWATCHED_FOLDER, &text);
        }
    }

    /// `path`, an ignored file, was read and changed during the run, so the run stores no pass. The
    /// watch sees that a file was read, and not by which program.
    pub(super) fn warn_changed(&mut self, target: &str, path: &Path, why: &mut String) {
        let Some(shown) = self.visible_ignored(path) else {
            self.warn(&RUN_WRITES_INPUT, &format!("1 protected ignored file changed after a program read it while `{target}` ran. The pass was not stored."));
            return;
        };
        let mut text = format!(
            "`{shown}` changed while `{target}` ran, after a program read it, and Git ignores it, so \
             the pass is not stored and the next run starts `{target}` again."
        );
        if let Some(advice) = super::super::cargo_advice::program(
            self.loaded,
            &self.place.repo,
            self.redactor(),
            path,
            true,
        ) {
            why.push_str(". ");
            why.push_str(&advice);
            text.push(' ');
            text.push_str(&advice);
            self.warn(&RUN_WRITES_INPUT, &text);
            return;
        }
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
        if let Some(hint) = self.place.exclude.hint(path) {
            text.push(' ');
            text.push_str(&hint);
        }
        self.warn(&RUN_WRITES_INPUT, &text);
    }

    /// The pass of `target` now checks ignored files a test opened.
    pub(super) fn warn_stamped(&mut self, target: &str, stamped: &Stamped) {
        if !self.loaded.project.warnings.ignored_read {
            return;
        }
        let mut text = stamped_text(target, stamped, &self.place.exclude, self.redactor());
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
        let shown = self.redactor().apply(text);
        self.wrong.push(Diagnostic::warning(code, shown));
    }
}

fn stamped_text(
    target: &str,
    stamped: &Stamped,
    rules: &FastIgnore,
    redactor: &Redactor,
) -> String {
    let total = stamped.count + stamped.private.len() + stamped.left_out;
    let more = if total > 1 {
        format!(" and {} more", total - 1)
    } else {
        String::new()
    };
    let mut text = if let Some(first) = redactor.visible_ignored(&stamped.first) {
        let mut text = format!(
            "The pass for `{target}` now checks ignored file `{first}`{more}, which a test opened."
        );
        if let Some(hint) = rules.hint(&stamped.first) {
            text.push(' ');
            text.push_str(&hint);
        }
        text
    } else {
        format!("A test in `{target}` opened 1 protected ignored file{more}.")
    };
    if !stamped.private.is_empty() {
        text.push_str(&format!(" fastgate never reads {} protected file(s), so a change to them does not start `{target}` again.",stamped.private.len()));
    }
    text
}

pub(super) fn gap_text(gap: &Gap, root: &Path, redactor: &Redactor) -> String {
    if let Gap::Folder { folder, why } = gap {
        let local = folder.strip_prefix(root).unwrap_or(folder);
        if local.as_os_str().is_empty() {
            return format!("cannot watch the checkout root: {}", redactor.apply(why));
        }
        return match redactor.visible_ignored(local) {
            Some(shown) => format!("cannot watch {shown}: {}", redactor.apply(why)),
            None => "cannot watch 1 protected ignored folder".into(),
        };
    }
    redactor.apply(&gap.to_string())
}

/// The text of the one warning for `gaps`, naming the first cause.
pub(super) fn gaps_text(gaps: &[Gap], root: &Path, redactor: &Redactor) -> Option<String> {
    let first = gap_text(gaps.first()?, root, redactor);
    let more = match gaps.len() {
        1 => String::new(),
        n => format!(" ({} more)", n - 1),
    };
    Some(format!(
        "Not every ignored file a test may read was watched: {first}{more}. A pass stored now \
         does not check those files; name the ones tests read in `include`."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_winning_keep_rule_silences_only_the_hint_for_the_opened_file() {
        let stamped = Stamped {
            first: "dist/build/output.json".into(),
            count: 1,
            ..Default::default()
        };
        let files = [(
            ".fastignore".to_owned(),
            "!/dist/build/output.json\n".to_owned(),
        )];
        let rules = FastIgnore::parse(files.into()).unwrap();
        let text = stamped_text("t", &stamped, &rules, &Redactor::default());
        assert!(text.contains("`dist/build/output.json`"), "{text}");
        assert!(!text.contains(".fastignore"), "{text}");
    }

    #[test]
    fn a_private_file_seen_after_a_public_one_is_only_counted() {
        let stamped = Stamped {
            first: "dist/public".into(),
            count: 1,
            private: vec!["dist/.env.private-later".into()],
            ..Default::default()
        };
        let rules = FastIgnore::parse(Default::default()).unwrap();
        let text = stamped_text("t", &stamped, &rules, &Redactor::default());
        assert!(text.contains("dist/public") && text.contains("protected"));
        assert!(!text.contains("private-later"));
    }
}
