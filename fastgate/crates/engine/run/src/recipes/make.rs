//! Runs the blocks that must run: each behind what it waits for, and side by side otherwise.

use super::evidence::Evidence;
use super::record::{Failure, Files, MadeDiff, Open, Record};
use super::run::{Ended, Runner};
use super::{Blocks, Moment};
use crate::process::redact::Redactor;
use crate::session::StepReport;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{Session, WorkCheck};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, mpsc};

/// What becomes of a block while the blocks run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Starts,
    Ends {
        good: bool,
    },
    /// It does not run: somebody else made its files meanwhile, or what it waits for failed.
    Stays,
}

/// Hears of each block that must run. The last word on one is that it ended or that it stays.
pub type Tells<'a> = &'a dyn Fn(&str, Told);

/// The slots granted by the run table for the combined requests of ready and running blocks.
pub type Share<'a> = &'a dyn Fn(usize) -> Result<usize, String>;

/// Whether a block waits for none of the outstanding work.
pub fn ready(
    recipes: &fastgate_workspace::config::Recipes,
    name: &str,
    open: impl Fn(&String) -> bool,
) -> bool {
    !recipes.blocks[name].after.iter().any(open)
}

/// What the blocks run in.
pub struct Making<'a> {
    pub folders: Option<&'a dyn super::folder::Folders>,
    pub session: &'a Session,
    pub check: WorkCheck<'a>,
    /// Still verifies the lease, but a request to stop the work allows cleanup.
    pub cleanup_check: WorkCheck<'a>,
    /// Where each block's log goes.
    pub dir: &'a Claimed,
    pub redactor: &'a Redactor,
    /// What the commands get of the grant, such as how many threads a build may take.
    pub env: &'a (dyn Fn(u32) -> Vec<(String, String)> + Sync),
    /// Threads available to the recipes.
    pub width: usize,
    /// Whether each block runs, whatever stands of it, as `--no-cache` asks.
    pub fresh: bool,
    /// Whether the run was stopped.
    pub stopped: &'a (dyn Fn() -> bool + Sync),
}

/// The blocks that ran, those still to come, and those that failed.
struct Progress {
    waiting: BTreeSet<String>,
    running: BTreeMap<String, usize>,
    failed: BTreeMap<String, Failure>,
    reports: Vec<StepReport>,
}

impl Progress {
    fn used(&self) -> usize {
        self.running.values().sum()
    }

    fn of<'n>(due: impl IntoIterator<Item = &'n String>) -> Self {
        Self {
            waiting: due.into_iter().cloned().collect(),
            running: BTreeMap::new(),
            failed: BTreeMap::new(),
            reports: Vec::new(),
        }
    }
}

/// One block's run as it starts, with what it depends on.
struct Starting {
    before: Result<Arc<Evidence>, String>,
    /// The record of its last good end, which says what it made then.
    prior: Option<Arc<Record>>,
    open: Open,
}

/// One block's run as it ended, with what it depended on before.
struct Done {
    name: String,
    before: Result<Arc<Evidence>, String>,
    prior: Option<Arc<Record>>,
    ended: Ended,
}

impl Blocks<'_> {
    /// Runs every due block. With a read audit, run one at a time and watch only the commands.
    /// When sharing the run, ask again as dependencies finish and return unused slots before
    /// telling the coordinator which checks can start.
    pub fn make(
        &self,
        due: &BTreeMap<String, String>,
        making: &Making<'_>,
        (tells, moment): (Tells<'_>, &mut Moment),
        mut watch: Option<&mut dyn FnMut(bool)>,
        share: Option<Share<'_>>,
    ) -> Result<Vec<StepReport>, String> {
        let mut progress = Progress::of(due.keys());

        let overlap = watch.is_none() && making.session.can_overlap();
        let ceiling = if overlap || share.is_some() {
            making.width.max(1)
        } else {
            1
        };
        let (send, receive) = mpsc::channel::<Done>();
        std::thread::scope(|scope| {
            let mut most = self.slots(&progress, ceiling, share, moment)?;
            loop {
                while progress.used() < most
                    && (overlap || progress.running.is_empty())
                    && !(making.stopped)()
                    && let Some(name) = self.next(&progress)
                {
                    let width = share.map(|_| {
                        let free = most - progress.used();
                        let count = if overlap {
                            self.ready(&progress).take(free).count()
                        } else {
                            1
                        };
                        moment.threads(&name).min(free.div_ceil(count))
                    });
                    progress.waiting.remove(&name);
                    let Some(Starting {
                        before,
                        prior,
                        open,
                    }) = self.start(&name, (making, moment), &mut progress)
                    else {
                        most = self.slots(&progress, ceiling, share, moment)?;
                        tells(&name, Told::Stays);
                        continue;
                    };
                    tells(&name, Told::Starts);
                    let runner = Runner::new(self, making, width);
                    if let Some(watch) = watch.as_deref_mut() {
                        watch(true);
                        let ended = runner.run(&name, self.block(&name), open);
                        watch(false);
                        *moment = std::mem::take(moment).next();
                        let done = Done {
                            name,
                            before,
                            prior,
                            ended,
                        };
                        self.end(done, (making, moment), &mut progress);
                        let ended = progress.reports.last().expect("it was just told");
                        tells(&ended.name, Told::Ends { good: ended.passed });
                        continue;
                    }
                    progress.running.insert(name.clone(), width.unwrap_or(1));
                    let send = send.clone();
                    scope.spawn(move || {
                        let ended = runner.run(&name, self.block(&name), open);
                        let done = Done {
                            name,
                            before,
                            prior,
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
                most = self.slots(&progress, ceiling, share, moment)?;
                let ended = progress.reports.last().expect("it was just told");
                tells(&ended.name, Told::Ends { good: ended.passed });
            }
            Ok(progress.reports)
        })
    }

    /// What a block that must run starts with, or `None` for one that is kept or cannot run.
    fn start(
        &self,
        name: &str,
        (making, moment): (&Making<'_>, &Moment),
        progress: &mut Progress,
    ) -> Option<Starting> {
        let record = self.record(name, moment);
        let failed = self.behind(name, progress);
        if let Some(failure) = failed.or_else(|| self.failed(record.as_deref())) {
            progress.failed.insert(name.to_owned(), failure);
            return None;
        }
        self.why_due(name, (making.fresh, moment))?;
        let before = self.before(name, record.as_deref(), moment);
        let prior = record.filter(|rec| rec.failed.is_none() && !rec.made.each.is_empty());
        let open = self.begin(name, making.dir.path(), moment);
        Some(Starting {
            before,
            prior,
            open,
        })
    }

    fn next(&self, progress: &Progress) -> Option<String> {
        self.ready(progress).next().cloned()
    }

    fn ready<'a>(&'a self, progress: &'a Progress) -> impl Iterator<Item = &'a String> {
        let open =
            |name: &String| progress.waiting.contains(name) || progress.running.contains_key(name);
        progress
            .waiting
            .iter()
            .filter(move |name| ready(&self.config.recipes, name, open))
    }

    fn slots(
        &self,
        progress: &Progress,
        ceiling: usize,
        share: Option<Share<'_>>,
        moment: &Moment,
    ) -> Result<usize, String> {
        let Some(share) = share else {
            return Ok(ceiling);
        };
        let held = progress.used();
        let ready = self.ready(progress).inspect(|name| {
            let _ = self.record(name, moment);
        });
        let wanted = held + moment.demand(ready, ceiling - held);
        if wanted == 0 {
            return Ok(0);
        }
        share(wanted)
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
            prior,
            ended,
        } = done;
        let made = match ended.why {
            None => self.after(&name, moment, prior.as_deref()),
            Some(why) => Err(why),
        };
        let mut report = StepReport {
            ram_cache: ended.folder,
            name: name.clone(),
            passed: made.is_ok(),
            started_ms: Some(ended.started_ms),
            wall: ended.wall,
            cpu: ended.cpu,
            log: ended.log.clone(),
            why: None,
            unkept: None,
            start_wait: None,
        };
        match made {
            Ok(made) => {
                report.unkept = self.good(
                    &name,
                    before,
                    prior,
                    (made, moment),
                    (
                        ended.threads,
                        report
                            .ram_cache
                            .as_ref()
                            .and_then(|r| r.measurement.clone()),
                    ),
                )
            }
            Err(why) => {
                let why = why.map(|why| making.redactor.apply(&why));
                report.why = why.clone();
                let failure = Failure {
                    why,
                    log: ended.log,
                };
                // One that somebody stopped did not fail: later work of the same grant runs it.
                let failed = (!(making.stopped)()).then(|| failure.clone());
                self.fail(&name, failed, moment);
                progress.failed.insert(name.clone(), failure);
            }
        }
        progress.reports.push(report);
    }

    /// Writes down a good end, and gives why that failed. Without a steady look at its inputs the
    /// block has no key.
    fn good(
        &self,
        name: &str,
        before: Result<Arc<Evidence>, String>,
        prior: Option<Arc<Record>>,
        (made, moment): (Files, &Moment),
        (threads, folder): (Option<usize>, Option<super::folder::Measurement>),
    ) -> Option<String> {
        let last_diff = prior
            .as_ref()
            .and_then(|prior| MadeDiff::between(&prior.made, &made));
        let mut record = Record {
            made,
            threads,
            folder,
            last_diff,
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
            // A narrower grant can make a parallel build take two waves, understating
            // the demand it already demonstrated with the same settings.
            if let Some(old) = prior.filter(|old| old.settings == now.settings) {
                record.threads = record.threads.max(old.threads);
            }
            record.key = Some(now.key.clone());
            record.settings.clone_from(&now.settings);
            record.inputs.clone_from(&now.inputs);
            record.code.clone_from(&now.code);
        }
        let unkept = self.keep(name, record, moment).err();
        if let Some(why) = &unkept {
            self.leave_word(name, why);
        }
        self.remember(name, now.as_deref().map(|now| (now, moment)));
        unkept.map(|why| why.to_string())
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

    /// Writes down an end that was not good, with how the block `failed` unless it was stopped.
    fn fail(&self, name: &str, failed: Option<Failure>, moment: &Moment) {
        let stopped = failed.is_none();
        let record = Record {
            failed,
            unknown: stopped.then(|| "its last run was stopped".to_owned()),
            grant: self.grant.clone(),
            ..Record::default()
        };
        let _ = self.keep(name, record, moment);
    }

    /// The files of a block that ended well, or what is wrong with them.
    fn after(
        &self,
        name: &str,
        moment: &Moment,
        prior: Option<&Record>,
    ) -> Result<Files, Option<String>> {
        let made = self.outputs(name, moment, prior).map_err(Some)?;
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
