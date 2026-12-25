//! Whether a pass can rest on the steps that ran before its target. Everything that a step may have
//! read must still be what it was, whether the targets run one after another in one process or
//! side by side in workers. What moved costs the pass and never the run, as for a target that
//! somebody edits while it runs.

use super::built_beside::Builds;
use super::preparation::{Revision, Revisions, Seal, ready_after};
use super::snapshot::Snapshot;
use super::{Run, Told, around};
use fastgate_cache::declared::{Preparation, RunInputs, Unlike, makes};
use fastgate_diag::{Diagnostic, codes::run::MAY_NOT_FIT};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// The inputs of a target at one moment, to compare with those of another.
pub struct Look {
    inputs: Arc<RunInputs>,
    /// The digest of what no file of the checkout holds, such as the tools.
    facts: String,
}

impl Look {
    pub(super) fn inputs(&self) -> &RunInputs {
        &self.inputs
    }

    pub(super) fn shared_inputs(&self) -> Arc<RunInputs> {
        Arc::clone(&self.inputs)
    }

    pub(super) fn facts(&self) -> &str {
        &self.facts
    }
}

impl std::fmt::Debug for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut shown = f.debug_struct("Look");
        shown.field("facts", &self.facts).finish_non_exhaustive()
    }
}

impl Snapshot {
    pub(super) fn look(&self) -> Look {
        Look {
            inputs: self.shared_inputs(),
            facts: self.facts_digest(),
        }
    }
}

/// Why no pass of a target can rest on the steps before it.
#[derive(Clone, Debug)]
pub struct Unrested {
    pub why: String,
    /// The file, as shown, that held something else for a step than it does for the target. The
    /// target's result may then not fit the files either.
    pub changed: Option<String>,
    /// The rest of the message when `why` names a question that a tool did not answer.
    pub unanswered: Option<Told>,
}

impl<T: Into<String>> From<T> for Unrested {
    fn from(why: T) -> Self {
        Self {
            why: why.into(),
            changed: None,
            unanswered: None,
        }
    }
}

/// The targets of a run that no pass can rest on.
pub type Unsettled = BTreeMap<String, Unrested>;

/// What a run says once when the file shown as `path` moved between its steps and its targets.
pub fn may_not_fit(path: &str) -> Diagnostic {
    Diagnostic::warning(
        &MAY_NOT_FIT,
        format!(
            "{path} changed after a recipe may have read it, so the results of the targets that \
             need the recipe may not fit the files as they are now. If a recipe itself writes the \
             file, name it in the `writes` of that recipe"
        ),
    )
}

impl Run<'_> {
    /// Whether everything that the steps before `target` may have read is in the look `now` what
    /// it was in the look `was`. With `between` the steps ran between the two looks, and without
    /// it they had ended. `above` has the steps of the `parts` target above it.
    pub(super) fn rests(
        &self,
        (target, above): (&str, &[String]),
        (was, now): (&Look, &Look),
        between: bool,
    ) -> Result<(), Unrested> {
        let when = match between {
            true => "while the recipes it needs ran",
            false => "after the recipes it needs had run",
        };
        if was.facts != now.facts {
            return Err(format!("a tool or a package changed {when}").into());
        }
        let config = &self.loaded.config;
        let steps = around::steps(config, above, &config.runs[target]);
        let inputs = steps.iter().flat_map(|(_, step)| &step.inputs);
        let inputs: Vec<_> = inputs.map(around::placed).collect();
        let (top, root) = (was.inputs.whole().root(), &self.loaded.root);
        let named = |path: &Path| makes(root, &inputs, &top.join(path)).unwrap_or(true);
        match was.inputs.unlike(&now.inputs, between, &named) {
            None => Ok(()),
            Some(unlike) => Err(self.unrested(&unlike, (when, between))),
        }
    }

    /// Whether the steps before `target` ran between the two looks and nothing moved but what they
    /// say they make, and no step reads what another one made.
    pub(super) fn left_by_steps(
        &self,
        target: &str,
        (was, now): (&Look, &Look),
    ) -> Result<(), Unrested> {
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        self.rests((target, above), (was, now), true)?;
        match was.inputs.moved_by_steps_alone(&now.inputs) {
            true => Ok(()),
            false => {
                Err("more than the `writes` of the recipes it needs moved while they ran".into())
            }
        }
    }

    fn unrested(&self, unlike: &Unlike, (when, between): (&str, bool)) -> Unrested {
        let shown = unlike.path.as_deref().map(|path| {
            let shown = self.visible_ignored(path);
            shown.map_or_else(|| "a protected input".into(), |path| format!("`{path}`"))
        });
        let Some(shown) = shown else {
            let what = if unlike.changed {
                "an input"
            } else {
                "Git's HEAD"
            };
            return format!("{what} moved {when}, so no pass can say what they read").into();
        };
        let moved = if unlike.changed {
            "changed"
        } else {
            "was written again"
        };
        let mut why = format!("{shown} {moved} {when}, so no pass can say what they read");
        if between && !unlike.made {
            why.push_str(NAME_IT);
        }
        Unrested {
            changed: (unlike.changed && !unlike.made).then_some(shown),
            ..why.into()
        }
    }

    /// Each target that no pass can rest on, from its look `before` the steps and the one after
    /// them, also after a second attempt. `above` has the steps of the `parts` target above each,
    /// and `builds` where the tools of the run's other targets write. Also whether the steps read
    /// what every target found after them, so that a second attempt would make nothing else.
    pub fn unsettled(
        &self,
        above: &BTreeMap<String, Vec<String>>,
        (before, after): (&Revisions, &Revisions),
        builds: &Builds,
    ) -> (Unsettled, bool) {
        let mut found = self.keyless.clone();
        let mut still = ready_after(before, after);
        for (name, now) in after {
            let Ok(now) = now else { continue };
            let above = above.get(name).map_or(&[][..], Vec::as_slice);
            let of = (name.as_str(), above);
            let rests = match before.get(name) {
                Some(Ok(was)) => {
                    let (rests, read) = self.settled(of, (was, now), builds);
                    still &= read;
                    rests
                }
                _ => {
                    still = false;
                    Err("its inputs could not be read before the recipes it needs ran".into())
                }
            };
            found.extend(rests.err().map(|why| (name.clone(), why)));
        }
        (found, still)
    }

    /// Whether a pass of a target can rest on the steps that ran between its looks `was` and `now`,
    /// and whether they read what the later one found.
    fn settled(
        &self,
        of: (&str, &[String]),
        (was, now): (&Revision, &Revision),
        builds: &Builds,
    ) -> (Result<(), Unrested>, bool) {
        let rests = match (&was.look, &now.look) {
            (Some(was), Some(now)) => self.rests(of, (was, now), true),
            _ => Ok(()),
        };
        if was == now || rests.is_err() || !self.steps_read_no_build(of, (was, now), builds) {
            let rests = rests.and_then(|()| self.none_came_and_went(was, now));
            return (rests, was == now);
        }
        (Ok(()), true)
    }

    /// A folder that moved alone tells of a file that came and went meanwhile, and a step may have
    /// read that one.
    fn none_came_and_went(&self, was: &Revision, now: &Revision) -> Result<(), Unrested> {
        let (moved, _) = Preparation::changes([(&*was.paths, &*now.paths)]);
        let Some(folder) = moved.iter().find(|path| now.paths.observes(path)) else {
            return Ok(());
        };
        let shown = self.visible_ignored(folder);
        let shown = shown.map_or_else(|| "a protected folder".into(), |path| format!("`{path}`"));
        Err(format!(
            "a file came and went in {shown} while the recipes it needs ran, so no pass can say \
             what they read{NAME_IT}"
        )
        .into())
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

const NAME_IT: &str = ". If a recipe writes it, name it in the `writes` of that recipe";
