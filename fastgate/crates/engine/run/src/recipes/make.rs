//! Runs the blocks that must run: each behind what it waits for, and side by side otherwise.

use super::Blocks;
use super::evidence::Evidence;
use super::record::{Failure, Record};
use super::run::{Ended, Runner};
use crate::process::redact::Redactor;
use crate::session::StepReport;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{Session, WorkCheck};
use fastgate_workspace::config::{Config, Filled};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc;

/// Hears each start of a block, and each end with whether it was good.
pub type Tells<'a> = &'a dyn Fn(&str, Option<bool>);

/// What the blocks run in.
pub struct Making<'a> {
    pub session: &'a Session,
    pub check: WorkCheck<'a>,
    /// Where each block's log goes.
    pub dir: &'a Claimed,
    pub redactor: &'a Redactor,
    /// What the commands get of the grant, such as how many threads a build may take.
    pub env: &'a [(String, String)],
    /// How many may run at once.
    pub width: usize,
    /// Whether each block runs, whatever stands of it, as `--no-cache` asks.
    pub fresh: bool,
    /// Whether the run was stopped.
    pub stopped: &'a (dyn Fn() -> bool + Sync),
}

/// Why a target cannot run: a block that it reads the files of failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub block: String,
    /// `None` when the log says it.
    pub why: Option<String>,
    pub log: PathBuf,
}

/// The variables that a block's commands get.
pub(super) fn environment(config: &Config, filled: &Filled) -> BTreeMap<String, String> {
    let mut env = crate::resource_command::environment();
    let language = std::env::vars_os().filter_map(|(name, value)| {
        let name = name
            .into_string()
            .ok()
            .filter(|name| name.starts_with("LC_"))?;
        Some((name, value.into_string().ok()?))
    });
    env.extend(language);
    let kept = config.pass_env.iter();
    env.extend(kept.filter_map(|name| Some((name.clone(), std::env::var(name).ok()?))));
    env.extend(filled.env.clone());
    env
}

/// The blocks that ran, those still to come, and those that failed.
struct Progress {
    waiting: BTreeSet<String>,
    running: BTreeSet<String>,
    failed: BTreeMap<String, Failure>,
    reports: Vec<StepReport>,
}

/// One block's run as it ended, with what it depended on before.
struct Done {
    name: String,
    before: Option<Evidence>,
    ended: Ended,
}

impl Blocks<'_> {
    /// Runs every block behind `targets` that must run, and says how each ended.
    pub fn make(&self, targets: &[&str], making: &Making<'_>, tells: Tells<'_>) -> Vec<StepReport> {
        let recipes = &self.config.recipes;
        let needed = recipes.needed(targets.iter().copied());
        let mut progress = Progress {
            waiting: needed.into_iter().map(str::to_owned).collect(),
            running: BTreeSet::new(),
            failed: BTreeMap::new(),
            reports: Vec::new(),
        };
        let runner = Runner::new(self.root, self.config, making);
        let most = if making.session.can_overlap() {
            making.width.max(1)
        } else {
            1
        };
        let (send, receive) = mpsc::channel::<Done>();
        std::thread::scope(|scope| {
            loop {
                while progress.running.len() < most
                    && let Some(name) = self.next(&progress)
                {
                    progress.waiting.remove(&name);
                    let record = self.record(&name);
                    let failed = self.behind(&name, &progress);
                    if let Some(failure) = failed.or_else(|| self.failed(record.as_ref())) {
                        progress.failed.insert(name, failure);
                        continue;
                    }
                    if self.why_due(&name, record.as_ref(), making.fresh).is_none() {
                        continue;
                    }
                    let before = self.before(&name, record.as_ref());
                    let left = self.begin(&name, record.as_ref(), making.dir.path());
                    tells(&name, None);
                    progress.running.insert(name.clone());
                    let (send, runner) = (send.clone(), &runner);
                    let block = self.block(&name);
                    scope.spawn(move || {
                        let ended = runner.run(&name, block, left);
                        let _ = send.send(Done {
                            name,
                            before,
                            ended,
                        });
                    });
                }
                if progress.running.is_empty() {
                    break;
                }
                let done = receive.recv().expect("a block that runs tells its end");
                progress.running.remove(&done.name);
                self.end(done, making, &mut progress);
                let ended = progress.reports.last().expect("it was just told");
                tells(&ended.name, Some(ended.passed));
            }
        });
        progress.reports
    }

    /// A block that waits for nothing that is still to come.
    fn next(&self, progress: &Progress) -> Option<String> {
        let open =
            |name: &String| progress.waiting.contains(name) || progress.running.contains(name);
        let ready = |name: &&String| !self.block(name).after.iter().any(open);
        progress.waiting.iter().find(ready).cloned()
    }

    fn behind(&self, name: &str, progress: &Progress) -> Option<Failure> {
        let mut after = self.block(name).after.iter();
        let (first, failure) = after.find_map(|name| Some((name, progress.failed.get(name)?)))?;
        Some(Failure {
            why: Some(format!("the recipe `{first}`, which it waits for, failed")),
            log: failure.log.clone(),
        })
    }

    /// How the block failed in the work of this grant, which does not try it twice.
    fn failed(&self, record: Option<&Record>) -> Option<Failure> {
        let record = record.filter(|record| self.settled(record))?;
        record.failed.clone()
    }

    fn before(&self, name: &str, record: Option<&Record>) -> Option<Evidence> {
        let known = self.block(name).always().is_none();
        known.then(|| self.evidence(name, record).ok()).flatten()
    }

    fn end(&self, done: Done, making: &Making<'_>, progress: &mut Progress) {
        let Done {
            name,
            before,
            ended,
        } = done;
        let made = match ended.why {
            None => self.after(&name),
            Some(why) => Err(why),
        };
        let mut report = StepReport {
            name: name.clone(),
            passed: made.is_ok(),
            started_ms: Some(ended.started_ms),
            wall: ended.wall,
            log: ended.log.clone(),
            why: None,
            start_wait: None,
        };
        match made {
            Ok(made) => {
                let steady = before.filter(|before| self.untouched(&name, before));
                let (key, settings, inputs, code) = steady.map_or_else(Default::default, |at| {
                    (Some(at.key), at.settings, at.inputs, at.code)
                });
                let grant = self.grant.clone();
                let record = Record {
                    key,
                    settings,
                    inputs,
                    code,
                    made,
                    grant,
                    ..Record::default()
                };
                self.keep(&name, &record);
            }
            Err(why) => {
                let why = why.map(|why| making.redactor.apply(&why));
                report.why = why.clone();
                self.fail(
                    &name,
                    Failure {
                        why,
                        log: ended.log,
                    },
                    progress,
                );
            }
        }
        progress.reports.push(report);
    }

    /// Whether nothing wrote a file that the block depends on since the look `before`. Otherwise
    /// nobody can say what its own files were made from, even when the old content is back.
    fn untouched(&self, name: &str, before: &Evidence) -> bool {
        let known = Record {
            inputs: before.inputs.clone(),
            ..Record::default()
        };
        let now = self.evidence(name, Some(&known));
        now.is_ok_and(|now| now.key == before.key && now.read == 0)
    }

    fn fail(&self, name: &str, failure: Failure, progress: &mut Progress) {
        let record = Record {
            failed: Some(failure.clone()),
            grant: self.grant.clone(),
            ..Record::default()
        };
        self.keep(name, &record);
        progress.failed.insert(name.to_owned(), failure);
    }

    /// The files of a block that ended well, or what is wrong with them.
    fn after(&self, name: &str) -> Result<super::record::Files, Option<String>> {
        let made = self.made(name, None).map_err(Some)?;
        match self.shared(name) {
            Some(why) => Err(Some(why)),
            None => Ok(made),
        }
    }

    /// A file of the block that another one writes too. Two globs can meet in a file that only
    /// exists now.
    fn shared(&self, name: &str) -> Option<String> {
        let own = super::files::list(
            self.root,
            &self.block(name).writes,
            super::files::Caches::Count,
        );
        let own = own.ok()?;
        let others = self
            .config
            .recipes
            .blocks
            .iter()
            .filter(|(other, _)| *other != name);
        others.into_iter().find_map(|(other, block)| {
            let file = own.iter().find(|file| self.makes(block, file))?;
            Some(format!(
                "both {name} and {other} write `{file}`; one block makes a file"
            ))
        })
    }

    /// The failed block that keeps `target` from running, in the work of this grant.
    pub fn blocked(&self, target: &str) -> Option<Blocked> {
        let needed = self.config.recipes.needed([target]);
        needed.into_iter().find_map(|name| {
            let failure = self.failed(self.record(name).as_ref())?;
            Some(Blocked {
                block: name.to_owned(),
                why: failure.why,
                log: failure.log,
            })
        })
    }
}
