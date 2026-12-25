//! Runs the blocks that must run: each behind what it waits for, and side by side otherwise.

use super::evidence::Evidence;
use super::record::{Failure, Files, Open, Record};
use super::run::{Ended, Runner};
use super::{Blocks, Moment};
use crate::process::redact::Redactor;
use crate::session::StepReport;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{Session, WorkCheck};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, mpsc};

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

/// The blocks that ran, those still to come, and those that failed.
struct Progress {
    waiting: BTreeSet<String>,
    running: BTreeSet<String>,
    failed: BTreeMap<String, Failure>,
    reports: Vec<StepReport>,
}

impl Progress {
    fn of(needed: BTreeSet<&str>) -> Self {
        Self {
            waiting: needed.into_iter().map(str::to_owned).collect(),
            running: BTreeSet::new(),
            failed: BTreeMap::new(),
            reports: Vec::new(),
        }
    }
}

/// One block's run as it ended, with what it depended on before.
struct Done {
    name: String,
    before: Result<Arc<Evidence>, String>,
    ended: Ended,
}

impl Blocks<'_> {
    /// Runs every block behind `targets` that must run, and says how each ended. `moment` is the
    /// look that said so.
    pub fn make(
        &self,
        targets: &[&str],
        making: &Making<'_>,
        (tells, moment): (Tells<'_>, &mut Moment),
    ) -> Vec<StepReport> {
        let needed = self.config.recipes.needed(targets.iter().copied());
        let mut progress = Progress::of(needed);
        let runner = Runner::new(self, making);
        let most = match making.session.can_overlap() {
            true => making.width.max(1),
            false => 1,
        };
        let (send, receive) = mpsc::channel::<Done>();
        std::thread::scope(|scope| {
            loop {
                while progress.running.len() < most
                    && let Some(name) = self.next(&progress)
                {
                    progress.waiting.remove(&name);
                    let Some((before, open)) = self.start(&name, (making, moment), &mut progress)
                    else {
                        continue;
                    };
                    tells(&name, None);
                    progress.running.insert(name.clone());
                    let (send, runner) = (send.clone(), &runner);
                    scope.spawn(move || {
                        let ended = runner.run(&name, self.block(&name), open);
                        let done = Done {
                            name,
                            before,
                            ended,
                        };
                        let _ = send.send(done);
                    });
                }
                if progress.running.is_empty() {
                    break;
                }
                let done = receive.recv().expect("a block that runs tells its end");
                progress.running.remove(&done.name);
                // It may have made new files.
                *moment = std::mem::take(moment).next();
                self.end(done, (making, moment), &mut progress);
                let ended = progress.reports.last().expect("it was just told");
                tells(&ended.name, Some(ended.passed));
            }
        });
        progress.reports
    }

    /// What a block that must run starts with, or `None` for one that is kept or cannot run.
    fn start(
        &self,
        name: &str,
        (making, moment): (&Making<'_>, &Moment),
        progress: &mut Progress,
    ) -> Option<(Result<Arc<Evidence>, String>, Open)> {
        let record = self.record(name, moment);
        let failed = self.behind(name, progress);
        if let Some(failure) = failed.or_else(|| self.failed(record.as_deref())) {
            progress.failed.insert(name.to_owned(), failure);
            return None;
        }
        self.why_due(name, (making.fresh, moment))?;
        let before = self.before(name, record.as_deref(), moment);
        let open = self.begin(name, making.dir.path(), moment);
        Some((before, open))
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

    fn before(
        &self,
        name: &str,
        record: Option<&Record>,
        moment: &Moment,
    ) -> Result<Arc<Evidence>, String> {
        if let Some(why) = self.block(name).always() {
            return Err(why.to_owned());
        }
        self.evidence(name, record, moment)
    }

    fn end(&self, done: Done, (making, moment): (&Making<'_>, &Moment), progress: &mut Progress) {
        let Done {
            name,
            before,
            ended,
        } = done;
        let made = match ended.why {
            None => self.after(&name, moment),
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
            Ok(made) => self.good(&name, before, (made, moment)),
            Err(why) => {
                let why = why.map(|why| making.redactor.apply(&why));
                report.why = why.clone();
                let log = ended.log;
                self.fail(&name, Failure { why, log }, (progress, moment));
            }
        }
        progress.reports.push(report);
    }

    /// Writes down a good end. Without a steady look at its inputs the block has no key.
    fn good(
        &self,
        name: &str,
        before: Result<Arc<Evidence>, String>,
        (made, moment): (Files, &Moment),
    ) {
        let mut record = Record {
            made,
            grant: self.grant.clone(),
            ..Record::default()
        };
        let now = match before {
            Ok(before) => self.untouched(name, &before, moment),
            Err(why) => {
                record.unknown = Some(why);
                None
            }
        };
        // Its stamps are the later ones, so they spare the next run more reads.
        if let Some(now) = &now {
            record.key = Some(now.key.clone());
            record.settings.clone_from(&now.settings);
            record.inputs.clone_from(&now.inputs);
            record.code.clone_from(&now.code);
        }
        self.keep(name, record, moment);
        self.remember(name, now.as_deref().map(|now| (now, moment)));
    }

    /// What the block depends on now, when nothing wrote one of these files since the look `before`.
    /// Otherwise nobody can say what its own files were made from, even when the old content is back.
    fn untouched(&self, name: &str, before: &Evidence, moment: &Moment) -> Option<Arc<Evidence>> {
        let known = Record {
            settings: before.settings.clone(),
            inputs: before.inputs.clone(),
            code: before.code.clone(),
            ..Record::default()
        };
        let now = self.evidence(name, Some(&known), moment).ok()?;
        before.untouched(&now).then_some(now)
    }

    fn fail(&self, name: &str, failure: Failure, (progress, moment): (&mut Progress, &Moment)) {
        let record = Record {
            failed: Some(failure.clone()),
            grant: self.grant.clone(),
            ..Record::default()
        };
        self.keep(name, record, moment);
        progress.failed.insert(name.to_owned(), failure);
    }

    /// The files of a block that ended well, or what is wrong with them.
    fn after(&self, name: &str, moment: &Moment) -> Result<Files, Option<String>> {
        let made = self.made(name, moment).map_err(Some)?;
        match self.shared(name, &made) {
            Some(why) => Err(Some(why)),
            None => Ok(made),
        }
    }

    /// A file of the block that another one writes too. Two globs can meet in a file that only
    /// exists now.
    fn shared(&self, name: &str, made: &Files) -> Option<String> {
        let mut others = self.config.recipes.blocks.iter();
        others.find_map(|(other, block)| {
            let makes = self.makes(block);
            let mut own = made.each.keys().filter(|_| other != name);
            let file = own.find(|file| makes(file))?;
            Some(format!(
                "both {name} and {other} write `{file}`; one block makes a file"
            ))
        })
    }
}
