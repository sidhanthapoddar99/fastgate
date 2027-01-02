//! What a person is told about the watch on ignored files: each line names the file and the
//! config line that settles it.

use super::Withheld;
use super::observed::{BOUND, Stamped, with_more};
use crate::process::redact::Redactor;
use crate::verdict_cache::Run;
use crate::verdict_cache::{Pending, snapshot::Snapshot};
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::{FoundFiles, Outputs};
use fastgate_diag::{
    Diagnostic,
    codes::{
        config::{BOUNDARY_READ, UNWATCHED_FOLDER},
        run::RUN_WRITES_INPUT,
    },
};
use fastgate_reuse::observe::Gap;
use fastgate_workspace::config::FastIgnore;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

impl Run<'_> {
    /// One warning per run for what could not be watched.
    pub(super) fn warn_gaps(&mut self, gaps: &[Gap]) {
        let said = self.wrong.iter().any(|d| d.code.id == UNWATCHED_FOLDER.id);
        if said {
            return;
        }
        if let Some(text) = gaps_text(gaps, &self.place.repo.top, self.redactor()) {
            self.warn(&UNWATCHED_FOLDER, None, &text);
        }
    }

    /// The end of a target whose pass is `held` back, with the look after its run, which says what
    /// else the run wrote. All of it is told now, so no later run finds one more.
    pub(in crate::verdict_cache) fn hold_back(
        &mut self,
        target: &str,
        held: Withheld,
        looked: Option<(Pending, Result<Snapshot, Unkeyable>)>,
    ) -> String {
        if held.changed.is_empty() {
            return held.why;
        }
        let mut wrote = Outputs::default();
        if let Some((pending, Ok(after))) = &looked {
            let outputs = Some(&mut wrote);
            // The pass is refused whatever this answers.
            let _ = (pending.before).verify_unchanged(after, outputs, self.redactor(), &|_| None);
        }
        let why = self.refuse_changed(target, held, &wrote.put_back);
        if let Some(change) = wrote.warning.take() {
            self.tell_what_it_writes(target, change, &wrote.changed_in);
        }
        why
    }

    /// The ignored files that `held` names were read and changed during the run, so the run stores no
    /// pass. The watch sees that a file was read, and not by which program. The files `put_back` would
    /// be the next reason, so the lines to commit name them too. Gives why no pass is stored.
    fn refuse_changed(&mut self, target: &str, held: Withheld, put_back: &FoundFiles) -> String {
        let Withheld { mut why, changed } = held;
        let shown: Vec<_> = changed
            .iter()
            .filter_map(|path| self.visible_ignored(path))
            .collect();
        let Some(first) = shown.first() else {
            let text = protected_text(target, changed.len());
            self.warn(&RUN_WRITES_INPUT, Some(target), &text);
            return why;
        };
        let mut text = changed_text(target, first, changed.len());
        if let Some(first) = put_back.files.first() {
            let back = with_more(format!("`{}`", first.display()), put_back.count());
            text.push_str(&format!(
                " {back} {} written too, with what was there before.",
                was(put_back.count())
            ));
        }
        // A program in a build folder has advice of its own, and no line settles it.
        let advice = |path: &PathBuf| self.program_advice(path);
        let (programs, files): (Vec<_>, Vec<_>) =
            changed.iter().partition(|path| advice(path).is_some());
        if let Some(advice) = programs.first().and_then(|path| advice(path)) {
            why.push_str(&format!(". {advice}"));
            text.push_str(&format!(" {advice}"));
        }
        // A line without the protected files would not settle it.
        if shown.len() == changed.len() {
            text.push_str(&self.changed_remedy(target, &files, put_back));
        }
        self.warn(&RUN_WRITES_INPUT, Some(target), &text);
        why
    }

    fn program_advice(&self, path: &Path) -> Option<String> {
        let repo = &self.place.repo;
        super::super::cargo_advice::program(self.loaded, repo, self.redactor(), path, true)
    }

    /// A declaration identifies the producer, but the watch cannot prove that
    /// this check did not read the output. Never suggest claiming it as its own.
    fn recipe_advice<'p>(
        &self,
        target: &str,
        paths: impl Iterator<Item = &'p Path>,
    ) -> Option<String> {
        let others = self.loaded.config.recipes.made_by_others(target);
        let mut outputs = BTreeMap::new();
        for path in paths {
            if let Some(own) = self.own(&self.place.repo.top.join(path))
                && let Some(recipe) = others.maker(&own)
            {
                outputs.entry(recipe).or_insert(path);
            }
        }
        if outputs.is_empty() {
            return None;
        }
        let mut text = String::new();
        for (recipe, path) in outputs {
            let file = self.redactor().ignored_description(path);
            text.push_str(&format!(
                " Recipe `{recipe}` lists {file} as an output. If `{target}` reads it, \
                 add `recipes: [{recipe}]` to `{target}` so it waits for the recipe."
            ));
        }
        Some(text)
    }

    /// The lines that say the run writes `files` and `put_back`, and for one file alone the rule that
    /// leaves it out.
    fn changed_remedy(&self, target: &str, files: &[&PathBuf], put_back: &FoundFiles) -> String {
        let mut text = String::new();
        let all = files.iter().copied().chain(&put_back.files);
        let all = all.map(PathBuf::as_path);
        if let Some(advice) = self.recipe_advice(target, all.clone()) {
            return advice;
        }
        if let Some(offer) = self.rewrites_line(all, put_back.more) {
            let spot = self.loaded.spot(target);
            text.push_str(&format!(
                " If `{target}` is the only program that writes {} during its run, commit these \
                 lines in {}:\n{}\n",
                if files.len() + put_back.count() == 1 {
                    "it"
                } else {
                    "them"
                },
                spot.file.display(),
                spot.lines("writes", &offer.list),
            ));
            if let Some(note) = offer.note {
                text.push_str(&format!("{note}."));
            }
        }
        if let ([only], true) = (files, put_back.is_empty())
            && let Some(hint) = self.place.exclude.hint(only)
        {
            text.push_str(&format!(" {hint}"));
        }
        text
    }

    /// The pass of `target` now checks ignored files a test opened.
    pub(super) fn warn_stamped(&mut self, target: &str, stamped: &Stamped) {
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
        self.warn(&BOUNDARY_READ, Some(target), &text);
    }

    fn warn(&mut self, code: &'static fastgate_diag::Code, check: Option<&str>, text: &str) {
        let shown = self.redactor().apply(text);
        let warning = Diagnostic::warning(code, shown);
        self.wrong.push(match check {
            Some(name) => warning.of_check(name),
            None => warning,
        });
    }
}

fn was(count: usize) -> &'static str {
    if count == 1 { "was" } else { "were" }
}

fn protected_text(target: &str, count: usize) -> String {
    let (files, them) = match count {
        1 => ("1 protected ignored file".to_owned(), "it"),
        n => (format!("{n} protected ignored files"), "them"),
    };
    format!(
        "{files} changed after a program read {them} while `{target}` ran. The pass was not stored."
    )
}

fn changed_text(target: &str, first: &str, count: usize) -> String {
    let files = with_more(format!("`{first}`"), count);
    let them = if count == 1 { "it" } else { "them" };
    format!(
        "{files} changed while `{target}` ran, after a program read {them}, and Git ignores {them}, so \
         the pass is not stored and the next run starts `{target}` again."
    )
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
        if let Some(recipe) = &stamped.recipe {
            text.push_str(&format!(
                " The recipe `{recipe}` makes it, and `{target}` does not wait for that. If a test reads \
                 it, add `recipes: [{recipe}]` to `{target}`, so that no test gets an old one."
            ));
        } else if let Some(hint) = rules.hint(&stamped.first) {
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
    match gap {
        Gap::Folder { folder, why } => {
            let local = folder.strip_prefix(root).unwrap_or(folder);
            if local.as_os_str().is_empty() {
                return format!("cannot watch the checkout root: {}", redactor.apply(why));
            }
            match redactor.visible_ignored(local) {
                Some(shown) => format!("cannot watch {shown}: {}", redactor.apply(why)),
                None => "cannot watch 1 protected ignored folder".into(),
            }
        }
        Gap::Lost(why) if why == fastgate_reuse::observe::QUEUE_OVERFLOW => format!(
            "{} (root can raise fs.inotify.max_queued_events)",
            redactor.apply(&gap.to_string())
        ),
        _ => redactor.apply(&gap.to_string()),
    }
}

/// The text of the one warning for `gaps`, naming the first cause.
pub(super) fn gaps_text(gaps: &[Gap], root: &Path, redactor: &Redactor) -> Option<String> {
    let first = gap_text(gaps.first()?, root, redactor);
    let more = match gaps.len() {
        1 => String::new(),
        n => format!(" ({} more)", n - 1),
    };
    let effect = if super::observed::failed(gaps) {
        "No pass is stored for this check."
    } else {
        "A stored pass misses those files. Name the ones tests read in `reads`."
    };
    Some(format!(
        "Not every ignored file a test may read was watched: {first}{more}. {effect}"
    ))
}

#[cfg(test)]
mod tests;
