//! Keep independent causes, including every caller of a shared script.
use super::super::{containers, self_selecting};
use super::{ELSEWHERE, Line, Reader, SESSION, argv, base, names_session};
use fastgate_cache::Unkeyable;
use std::collections::BTreeSet;

impl Reader<'_> {
    pub(super) fn judge(&mut self, line: &Line) {
        let words: Vec<&str> = line.words.iter().map(String::as_str).collect();
        if line.inputs_only {
            self.found.git |= words.iter().any(|w| matches!(base(w), "git" | "eval"));
            return;
        }
        let place = line
            .from
            .as_ref()
            .map(|from| format!(" in `{from}`"))
            .unwrap_or_default();
        let mut add = |reason| {
            self.reasons.insert((line.caller(), reason));
        };
        let operands = if line.opaque {
            &words[..]
        } else {
            &words[..argv::data_start(&line.words)]
        };
        let mut choices = self_selecting::choices(operands, line.certain);
        if (line.opaque || operands[0].is_empty())
            && let Some(choice) = self_selecting::possible_comparison(operands)
            && !choices.contains(&choice)
        {
            choices.push(choice);
        }
        for choice in choices {
            add(format!(
                "`{choice}`{place} chooses its tests by Git's history or the last run"
            ));
        }
        let programs = if line.opaque { &words[..] } else { &words[..1] };
        for &word in programs {
            let program = base(word);
            self.found.git |= matches!(program, "eval" | "git");
            if ELSEWHERE.contains(&program) {
                add(format!("`{program}`{place} has a state that no file shows"));
            }
            if let Some(engine) = containers::engine(word) {
                let mut all = words.clone();
                all.extend(line.settings.iter().map(String::as_str));
                if !self.containers {
                    add(format!(
                        "`{program}`{place} has a state that no file shows. `container-images` can name what its containers start from"
                    ));
                } else if let Some(option) = containers::elsewhere(&all) {
                    add(format!(
                        "`{option}`{place} sends `{program}` to another engine, whose images are not asked for"
                    ));
                } else {
                    self.found.engines.insert(engine);
                }
            }
        }
        if let Some(word) = session(operands) {
            add(format!(
                "`{word}`{place} reaches a database session that no file shows"
            ));
        }
    }

    pub(super) fn explain(&self) -> Unkeyable {
        let mut explanations = Vec::new();
        for (from, reason) in &self.reasons {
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
        Unkeyable(explanations.join("\n"))
    }
}

/// The word among `words` that opens a database session or takes a copy from one.
fn session<'a>(words: &[&'a str]) -> Option<&'a str> {
    let own = |word: &&&str| base(word) == "wrap-db" || names_session(word);
    let pair = |pair: &&[&str]| {
        pair[1] == "db" && base(pair[0]) == "fastgate"
            || pair[0] == "db" && SESSION.contains(&pair[1])
    };
    let pair = || words.windows(2).find(pair).map(|_| "fastgate db");
    words.iter().find(own).copied().or_else(pair)
}
