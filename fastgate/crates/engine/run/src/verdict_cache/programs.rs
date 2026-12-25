//! What a test program meets besides its files, as the key of its target holds it. A program that keeps
//! its own pass has this in the pass's key beside its files, so its pass answers only where the
//! target's own pass could.

use super::boundary::gap_text;
use super::decide::Decided;
use super::key::{Built, action, effective_environment, settings, written_environment};
use super::{Pending, Run, around, decide};
use crate::contract::Programs;
use crate::session::TargetReport;
use fastgate_cache::files::ignored::noise;
use fastgate_cache::ordinary::KeyedRun;
use fastgate_diag::codes::config::PROGRAMS_RUN;
use fastgate_reuse::observe::Observed;
use fastgate_reuse::program::Mode;
use std::collections::BTreeMap;

impl Run<'_> {
    /// What a runner may do with the test programs of `target`, which the run looked up: `None`
    /// for one it did not, because then no key holds its settings.
    pub(crate) fn programs(&self, target: &str) -> Option<Programs> {
        if self.audit || self.filters.on(target).is_some() {
            return None;
        }
        let pending = self.pending.get(target);
        let mut settled = self.settled.get(target)?.clone();
        let watched = pending.map_or_else(Vec::new, |pending| pending.watch.planned().to_vec());
        for entry in &watched {
            let own = entry.strip_prefix(&self.place.repo.top).unwrap_or(entry);
            // An editor's swap file comes and goes with each file that a person opens.
            if !own.to_str().is_some_and(|name| noise(name, false)) {
                settled.push_str(&format!("\n{own:?}"));
            }
        }
        // A run that checks the target's own kept pass runs every test, so no kept test answers.
        let checking = pending.is_some_and(|pending| pending.choice.sampled.is_some());
        let mode = if checking {
            Mode::Off
        } else if self.shadow.is_some() {
            Mode::Shadow
        } else {
            Mode::On
        };
        Some(Programs::new(
            mode,
            (settled, watched),
            decide::first_rate(),
        ))
    }

    /// Ends the look at the tests of `target` that keep passes of their own: stores the passes that
    /// its runner left, and keeps for `fastgate why` what it told.
    pub(crate) fn keep_programs(&mut self, target: &TargetReport, programs: Programs) {
        let mut told = programs.told();
        told.extend(self.store_programs(target, programs));
        if let Some((_, note)) = self.decisions.get_mut(&target.name) {
            note.programs = told;
        }
    }

    /// Stores the passes that the runner of `target` left, whose watch has ended. A test that rests
    /// on its pass opens nothing for the watch to see, so the pass must come from a run in which no
    /// test opened a file that no key holds. The watch names no reader, so one such file keeps every
    /// pass out. So does a new file, which one test may have made for another, and a gap. Returns why
    /// it stores none.
    fn store_programs(&mut self, target: &TargetReport, programs: Programs) -> Option<String> {
        let left = programs.left();
        if left.iter().all(|(_, under)| under.is_empty()) {
            return None;
        }
        let pending = self.pending.get(&target.name);
        let seen = pending.and_then(|pending| Some((pending, pending.watch.ended()?)));
        if let Some(why) = seen.and_then(|seen| self.why_none(target, seen)) {
            let cause = format!(
                "The tests that ran in `{}` keep no passes of their own, so they run again after \
                 the next edit, because {why}",
                target.name
            );
            self.warn_once(&PROGRAMS_RUN, &cause);
            return Some(cause);
        }
        for (passes, under) in left {
            for under in under {
                // A pass that is not stored costs a run, never an answer.
                let _ = passes.store(&under);
            }
        }
        None
    }

    /// Why no test that ran in `target` keeps its pass, by what its watch saw.
    fn why_none(
        &self,
        target: &TargetReport,
        (pending, observed): (&Pending, &Observed),
    ) -> Option<String> {
        let top = &self.place.repo.top;
        let opened = observed.stable.iter().chain(&observed.changed);
        let opened = self.beside(target, pending, opened);
        let came = || self.beside(target, pending, observed.came.iter());
        let Some(path) = opened.or_else(came) else {
            let gap = gap_text(observed.gaps.first()?, top, self.redactor());
            return Some(format!(
                "not every ignored file could be watched: {gap}. Add a folder that no test reads \
                 to `.fastignore`."
            ));
        };
        let own = path.strip_prefix(top).unwrap_or(path);
        let file = self.redactor().ignored_description(own);
        let did = opened.map_or("came", |_| "was opened");
        let shown = self.visible_ignored(own);
        let hint = shown.and_then(|_| self.place.exclude.hint(own));
        let hint = hint.map_or_else(String::new, |hint| format!(" {hint}"));
        Some(format!(
            "{file} {did} while they ran. Nothing says by which program: often it is another one, \
             such as an editor that indexes the checkout, and then the next run can keep them.{hint} \
             Name a file that a test reads in the test's `[cmake]` entry too."
        ))
    }

    /// Keeps for each of `asked` that `decided` leaves to run what its test programs meet, from the
    /// look that decided.
    pub(super) fn settle_programs(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        decided: &Decided,
    ) {
        for (target, environment) in asked {
            let runs = !decided.reused.contains_key(target);
            let settled = runs
                .then(|| self.settled_key(target, environment))
                .flatten();
            match settled {
                Some(settled) => self.settled.insert(target.clone(), settled),
                None => self.settled.remove(target),
            };
        }
    }

    /// The digest of the parts of `target`'s key that no file of the checkout holds, `None` when
    /// nobody can tell them.
    fn settled_key(&self, target: &str, environment: &BTreeMap<String, String>) -> Option<String> {
        let run = self.loaded.config.runs.get(target)?;
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let steps = around::steps(&self.loaded.config, above, run);
        let inherits = self.inherits(run, &steps)?;
        let steps = (&steps[..], &inherits);
        let action = action(self.loaded, (target, run), steps, Built::Alone)?;
        let effective = effective_environment(environment, &run.env);
        let facts = match self.pending.get(target) {
            Some(pending) => pending.before.beside_files(),
            // It has no key, such as for a compiler that only a configure finds.
            None if run.wrap.is_empty() => Vec::new(),
            None => return None,
        };
        let keyed = KeyedRun {
            action: &action,
            settings: &settings(self.loaded, target, run),
            environment: &written_environment(self.loaded, target, &effective),
            configs: &self.configs,
            inputs: &[],
            whole: None,
            facts: &facts,
        };
        Some(self.store.verdict_key(self.scope(), target, keyed).selector)
    }
}
