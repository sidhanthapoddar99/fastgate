//! The targets that no pass can rest on, because what the shared steps may have read moved while
//! they ran, also the second time. As for a target that runs behind its own steps, that costs the
//! pass and never the run.

use super::preparation::{Revision, Revisions, Seal};
use super::{Run, around};
use fastgate_cache::declared::Preparation;
use std::collections::BTreeMap;
use std::path::Path;

/// Why no pass of each target is stored.
pub type Unsettled = BTreeMap<String, String>;

impl Run<'_> {
    /// Each target whose look `before` the steps differs from the one after them in more than what
    /// the look after them answers for. That look is the last one this process took. `above` has
    /// the steps of the `parts` target above each.
    pub fn unsettled(
        &self,
        above: &BTreeMap<String, Vec<String>>,
        (before, after): (&Revisions, &Revisions),
    ) -> Unsettled {
        let mut found = Unsettled::new();
        for (name, now) in after {
            let Ok(now) = now else { continue };
            let above = above.get(name).map_or(&[][..], Vec::as_slice);
            let why = match before.get(name) {
                Some(Ok(was)) if was == now => None,
                Some(Ok(was)) => self.unread((name, above), was, now),
                _ => Some("its inputs could not be read before the steps it needs ran".into()),
            };
            found.extend(why.map(|why| (name.clone(), why)));
        }
        found
    }

    /// Why the steps of `target` may have read something else than what was there after them.
    fn unread(
        &self,
        (target, above): (&str, &[String]),
        was: &Revision,
        now: &Revision,
    ) -> Option<String> {
        if was.facts != now.facts {
            return Some("a tool or a package changed while the steps it needs ran".into());
        }
        let config = &self.loaded.config;
        // What an ignored file holds right after a step that does not say what it reads counts for
        // the target. A folder that moved alone tells of a file that came and went meanwhile, and
        // the step may have read that one.
        let answered = around::unsaid(config, above, &config.runs[target]);
        let listed = |path: &Path| self.files.as_ref().is_none_or(|files| files.lists(path));
        let settled = |path: &Path| answered && !now.paths.observes(path) && !listed(path);
        let (paths, removed) = Preparation::changes([(&*was.paths, &*now.paths)]);
        let moved = paths.iter().find(|path| !settled(path));
        if moved.is_none() && removed == 0 && !paths.is_empty() {
            return None;
        }
        let shown = moved.and_then(|path| self.visible_ignored(path));
        let shown = shown.map_or_else(|| "an input".to_owned(), |path| format!("`{path}`"));
        Some(format!(
            "{shown} moved each time the steps it needs ran, so no pass can say what they read. \
             If a step writes it, name it in the `outputs` of that step"
        ))
    }

    /// In a worker: lets `target`, which runs after the steps of `seal`, store no pass when the
    /// coordinator found that none can rest on them.
    pub(crate) fn rest_on_prepared(&mut self, target: &str, seal: &Seal) {
        if let Some(why) = &seal.unsettled
            && self.pending.remove(target).is_some()
        {
            self.refuse(target, why.clone());
        }
    }
}
