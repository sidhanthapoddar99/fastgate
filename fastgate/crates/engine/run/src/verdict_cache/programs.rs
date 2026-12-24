//! What a test program meets besides its files, as the key of its target holds it. A program that keeps
//! its own pass has this in the pass's key beside its files, so its pass answers only where the
//! target's own pass could.

use super::decide::Decided;
use super::key::{Built, action, effective_environment, settings, written_environment};
use super::{Run, around, decide};
use crate::contract::Programs;
use fastgate_cache::ordinary::KeyedRun;
use fastgate_diag::codes::config::PROGRAMS_RUN;
use fastgate_reuse::program::Mode;
use std::collections::BTreeMap;

impl Run<'_> {
    /// What a runner may do with the test programs of `target`, which the run looked up: `None`
    /// for one it did not, because then no key holds its settings.
    pub(crate) fn programs(&self, target: &str) -> Option<Programs> {
        // A program that does not run is not watched, so the ignored files it reads would be
        // missing from the new pass while a watch is planned or running.
        let pending = self.pending.get(target);
        let watching = pending.is_some_and(|pending| pending.watch.watching());
        if self.audit || watching || self.filters.on(target).is_some() {
            return None;
        }
        let settled = self.settled.get(target)?.clone();
        // A run that checks the target's own kept pass runs every test, so no kept test answers.
        let checking = pending.is_some_and(|pending| pending.choice.sampled.is_some());
        let mode = if checking {
            Mode::Off
        } else if self.shadow.is_some() {
            Mode::Shadow
        } else {
            Mode::On
        };
        Some(Programs::new(mode, settled, decide::first_rate()))
    }

    /// Says once in a run that every test program of `target` runs because ignored files are watched
    /// while it does, before that watch begins.
    pub(crate) fn tell_programs_run(&mut self, target: &str) {
        let told = self
            .wrong
            .iter()
            .any(|said| said.code.id == PROGRAMS_RUN.id);
        let settled = self.settled.contains_key(target) && self.filters.on(target).is_none();
        let Some(pending) = self.pending.get(target).filter(|_| settled && !told) else {
            return;
        };
        let top = pending.before.files.root();
        let entries = pending.watch.planned();
        if entries.is_empty() || self.audit {
            return;
        }
        let shown = entries.iter().find_map(|entry| {
            let own = entry.strip_prefix(top).ok()?;
            let name = self.visible_ignored(own)?;
            let rules = &self.place.exclude;
            Some(match entry.is_dir() {
                true => (format!(" such as `{name}/`"), rules.unused_folder_hint(own)),
                false => (format!(" such as `{name}`"), rules.hint(own)),
            })
        });
        let (such, hint) = shown.unwrap_or_default();
        let hint = hint.map_or_else(String::new, |hint| format!(" {hint}"));
        let cause = format!(
            "The tests of `{target}` keep no passes of their own, so each one runs after every edit, \
             because ignored files{such} are watched while they run.{hint} Name a file that a test \
             reads in the test's `[cmake]` entry too."
        );
        self.warn_once(&PROGRAMS_RUN, &cause);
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
            settings: &settings(run),
            environment: &written_environment(self.loaded, target, &effective),
            configs: &self.configs,
            inputs: &[],
            whole: None,
            facts: &facts,
        };
        Some(self.store.verdict_key(self.scope(), target, keyed).selector)
    }
}
