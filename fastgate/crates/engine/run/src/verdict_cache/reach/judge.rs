//! Keep independent causes, including every caller of a shared script.
use super::super::{containers, self_selecting};
use super::{ELSEWHERE, Line, Origin, Reader, base};
use fastgate_cache::Unkeyable;
use std::collections::BTreeSet;

/// The sole decision point for every proposed refusal. An inert route
/// cannot remove evidence from an independent occurrence.
#[derive(Default)]
pub(super) struct Refusals {
    kept: BTreeSet<(Option<String>, String)>,
    #[cfg(test)]
    pub(super) suppressed: Vec<(String, super::proof::Inert)>,
}

impl Refusals {
    fn record(
        &mut self,
        caller: Option<String>,
        reason: String,
        proof: Option<&super::proof::Inert>,
    ) {
        if let Some(_proof) = proof {
            #[cfg(test)]
            self.suppressed.push((reason, _proof.clone()));
            return;
        }
        self.kept.insert((caller, reason));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }
}

impl Reader<'_> {
    pub(super) fn judge(&mut self, line: &Line) {
        if self.record_reasons || !self.found.git_selection {
            self.selection(line);
        }
        let mut add = |reason| {
            self.reasons
                .record(line.caller(), reason, line.proof.as_ref());
        };
        let place = || {
            line.from
                .as_ref()
                .map(|from| format!(" in `{from}`"))
                .unwrap_or_default()
        };
        let everything = self.allowed.everything;
        let programs = if line.origin != Origin::Call {
            &line.words[..]
        } else {
            &line.words[..1]
        };
        for word in programs {
            let program = base(word);
            self.found.git |= matches!(program, "eval" | "git");
            if self.record_reasons && !everything && ELSEWHERE.contains(&program) {
                add(format!(
                    "`{program}`{} has a state that no file shows",
                    place()
                ));
            }
            if let Some(engine) = containers::engine(word) {
                if !self.allowed.containers {
                    if self.record_reasons && !everything {
                        add(format!(
                            "`{program}`{} has a state that no file shows. `container-images` can name what its containers start from. When the check only calls a fake `{program}`, write `container-images: []`",
                            place()
                        ));
                    }
                    continue;
                }
                let all: Vec<&str> = line
                    .words
                    .iter()
                    .chain(&line.settings)
                    .map(String::as_str)
                    .collect();
                if let Some(option) = containers::elsewhere(&all) {
                    if self.record_reasons && !everything {
                        add(format!(
                            "`{option}`{} sends `{program}` to another engine, whose images are not asked for",
                            place()
                        ));
                    }
                } else {
                    self.found.engines.insert(engine);
                }
            }
        }
    }

    fn selection(&mut self, line: &Line) {
        let mut refuse = |why: String| {
            if self.record_reasons {
                self.reasons.record(line.caller(), why, line.proof.as_ref());
            }
        };
        let place = || {
            line.from
                .as_ref()
                .map_or_else(String::new, |p| format!(" in `{p}`"))
        };
        let words: Vec<_> = line.words.iter().map(String::as_str).collect();
        // Source tokens can combine a help message with a flag of an unrelated command.
        let program = super::argv::program(&line.words);
        let git = line.origin == Origin::Call && base(&program[0]) == "git";
        if git
            && self.record_reasons
            && let Some(what) = self_selecting::outside(&words[words.len() - program.len() + 1..])
        {
            refuse(format!(
                "`{what}`{} asks for more than the local files and Git refs can show",
                place()
            ));
        }
        let possible = line.origin != Origin::Call || words[0].is_empty();
        let comparison = possible
            .then(|| self_selecting::possible_comparison(&words))
            .flatten();
        let choices = self_selecting::choices(&words, line.certain || git);
        for choice in choices.into_iter().chain(comparison) {
            if self_selecting::follows_last_run(&choice, &words) {
                refuse(format!(
                    "`{choice}`{} chooses its tests by an earlier run",
                    place()
                ));
            } else if choice != "--failed" && !self.allowed.everything && line.proof.is_none() {
                self.found.git_selection = true;
            }
        }
    }

    pub(super) fn explain(&self) -> Unkeyable {
        let mut explanations = Vec::new();
        for (from, reason) in &self.reasons.kept {
            let mut via = BTreeSet::new();
            let mut pending: Vec<_> = from.iter().collect();
            while let Some(file) = pending.pop() {
                for caller in self.callers.get(file).into_iter().flatten() {
                    if Some(caller) != from.as_ref() && via.insert(caller) {
                        pending.push(caller);
                    }
                }
            }
            // The advice after the first sentence is not about the callers.
            let (cause, advice) = match reason.split_once(". ") {
                Some((cause, advice)) => (cause, format!(". {advice}")),
                None => (&reason[..], String::new()),
            };
            let mut explanation = format!("the check always runs, because {cause}");
            if !via.is_empty() {
                let names = via
                    .iter()
                    .map(|path| format!("`{path}`"))
                    .collect::<Vec<_>>();
                explanation.push_str(&format!(" (called from {})", names.join(", ")));
            }
            explanations.push(explanation + &advice);
        }
        Unkeyable::new(explanations.join("\n") + &self.found.data_note())
    }
}
