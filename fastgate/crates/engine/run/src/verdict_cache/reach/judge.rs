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
        if self.record_reasons {
            let words: Vec<&str> = line.words.iter().map(String::as_str).collect();
            let mut choices = self_selecting::choices(&words, line.certain);
            if (line.origin != Origin::Call || words[0].is_empty())
                && let Some(choice) = self_selecting::possible_comparison(&words)
                && !choices.contains(&choice)
            {
                choices.push(choice);
            }
            for choice in choices {
                if everything && !self_selecting::follows_last_run(&choice, &words) {
                    continue;
                }
                add(format!(
                    "`{choice}`{} chooses its tests by Git's history or the last run",
                    place()
                ));
            }
        }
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
                            "`{program}`{} has a state that no file shows. `container-images` can name what its containers start from",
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
                    if line.from.is_some() {
                        self.found.script_engines.insert(engine);
                    }
                }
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
            let mut explanation = format!("the target always runs, because {reason}");
            if !via.is_empty() {
                let names = via
                    .iter()
                    .map(|path| format!("`{path}`"))
                    .collect::<Vec<_>>();
                explanation.push_str(&format!(" (called from {})", names.join(", ")));
            }
            explanations.push(explanation);
        }
        Unkeyable::new(explanations.join("\n") + &self.found.data_note())
    }
}
