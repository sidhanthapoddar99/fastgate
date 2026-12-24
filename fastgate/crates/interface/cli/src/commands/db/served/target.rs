//! The project's databases as the targets of one run use them: the worker that runs a target opens
//! one session inside its own share of the machine.

use super::resolve;
use crate::frame::spec::Failure;
use crate::frame::worker::DatabaseWork;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_exec::process::owned;
use fastgate_queue::Lease;
use fastgate_run::database::{self, Copy, Launched, Limit, Refused, Session};
use fastgate_store::{Area, Home};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Instant;

pub(crate) struct Databases<'a> {
    loaded: &'a Loaded,
    home: &'a Home,
    lease: Option<(&'a Lease, Option<&'a DatabaseWork>)>,
}

impl<'a> Databases<'a> {
    /// The databases of `loaded`. `lease` is the share of the run that may open them, and `None`
    /// where nothing but their state is asked.
    pub(crate) fn new(
        loaded: &'a Loaded,
        home: &'a Home,
        lease: Option<(&'a Lease, Option<&'a DatabaseWork>)>,
    ) -> Self {
        Self {
            loaded,
            home,
            lease,
        }
    }

    fn named(&self, name: &str) -> fastgate_diag::Result<fastgate_db::Database> {
        let internal = || Diagnostic::error(&code::BAD_STATE, "the database could not be read");
        let first = |why: Failure| why.0.into_iter().next().unwrap_or_else(internal).boxed();
        resolve::database(self.loaded, name).map_err(first)
    }
}

impl database::Databases for Databases<'_> {
    fn state(&self, name: &str) -> Result<String, String> {
        let state = self
            .named(name)
            .and_then(|named| fastgate_db::state(&named));
        state.map_err(|why| {
            format!(
                "the state of the database `{name}` is unknown: {}",
                why.cause
            )
        })
    }

    fn open(
        &self,
        name: &str,
        env: &fastgate_base::env::LaunchEnv,
        until: Instant,
    ) -> fastgate_diag::Result<Arc<dyn Session>> {
        let (opened, _) = self.start(name, env, until, None)?;
        Ok(opened)
    }

    fn workers(
        &self,
        db: &fastgate_workspace::config::WorkerDatabase,
        env: &BTreeMap<String, String>,
        width: u32,
        until: Instant,
    ) -> fastgate_diag::Result<database::Workers> {
        let (lease, selection) = self.grant()?;
        let count = verified(self.loaded, selection, lease, db, width)?;
        let env = fastgate_base::env::LaunchEnv {
            set: env.clone(),
            ..Default::default()
        };
        let (session, binding) = self.start(&db.name, &env, until, Some((count, &db.urls_env)))?;
        let binding =
            binding.ok_or_else(|| Diagnostic::error(&code::BAD_STATE, "missing worker URLs"))?;
        Ok(database::Workers {
            session,
            binding,
            count,
        })
    }
}

impl Databases<'_> {
    fn grant(&self) -> fastgate_diag::Result<(&Lease, Option<&DatabaseWork>)> {
        self.lease.ok_or_else(|| {
            Diagnostic::error(
                &code::BAD_STATE,
                "only a run's worker opens a database session",
            )
            .boxed()
        })
    }

    fn start(
        &self,
        name: &str,
        env: &fastgate_base::env::LaunchEnv,
        until: Instant,
        workers: Option<(u32, &str)>,
    ) -> fastgate_diag::Result<(Arc<Open>, Option<Copy>)> {
        let (lease, _) = self.grant()?;
        let database = self.named(name)?;
        let stop = Stop::register();
        let unfinished = |failed: fastgate_db::Target| {
            if owned::stopping() {
                let _ = stop.0.send(Box::new(move || {
                    fastgate_db::report_after_stop(failed.close())
                }));
            }
        };
        let dir = self.home.path(Area::Db);
        let share = (
            lease,
            super::maintain_borrower as fastgate_db::BorrowerMaintenance,
        );
        let (target, binding) = match workers {
            Some(pool) => {
                let (target, bound) = fastgate_db::Target::open_workers(
                    &dir,
                    &database,
                    share,
                    env.set.clone(),
                    until,
                    pool,
                    unfinished,
                )?;
                let copy = binding(name.into(), bound);
                (target, Some(copy))
            }
            None => (
                fastgate_db::Target::open(&dir, &database, share, env.clone(), until, unfinished)?,
                None,
            ),
        };
        Ok((stop.attach(target), binding))
    }
}

/// The stop handler can await startup without locking it. An interrupted open that still needs
/// cleanup hands the handler its target; an open session leaves the handler a claim on it.
struct Stop(mpsc::SyncSender<Box<dyn FnOnce() + Send>>);

impl Stop {
    fn register() -> Self {
        let (send, receive) = mpsc::sync_channel::<Box<dyn FnOnce() + Send>>(1);
        owned::at_stop(move || {
            if let Ok(close) = receive.recv_timeout(fastgate_queue::launch::GRACE) {
                close();
            }
        });
        Self(send)
    }

    fn attach(self, target: fastgate_db::Target) -> Arc<Open> {
        let (open, at_stop) = fastgate_db::Claimed::new(target);
        let _ = self
            .0
            .send(Box::new(move || fastgate_db::report_after_stop(at_stop())));
        Arc::new(Open(open))
    }
}

fn binding(name: String, bound: fastgate_db::bind::Bound) -> Copy {
    Copy {
        name,
        set: bound.set,
        removed: bound
            .remove
            .into_iter()
            .map(|k| k.to_string_lossy().into_owned())
            .collect(),
    }
}

struct Open(fastgate_db::Claimed<fastgate_db::Target>);

impl Session for Open {
    fn copy(&self, case: &str) -> fastgate_diag::Result<Copy> {
        let (name, bound) = self.0.target().copy(case)?;
        Ok(binding(name, bound))
    }

    fn drop(&self, copy: &Copy) -> fastgate_diag::Result<()> {
        self.0.target().drop(&copy.name)
    }

    fn refused(&self, failed: &[Launched]) -> Vec<Refused> {
        use fastgate_db::refusals::{Launch, Limit as Whose};
        let launches: Vec<_> = failed
            .iter()
            .map(|l| Launch {
                copy: &l.copy,
                from: l.from,
                to: l.to,
            })
            .collect();
        let refused = self.0.target().refused(&launches);
        refused
            .into_iter()
            .map(|(index, whose, line)| Refused {
                launch: failed[index].clone(),
                limit: match whose {
                    Whose::Role => Limit::Role,
                    Whose::Server => Limit::Server,
                },
                line,
            })
            .collect()
    }

    fn close(&self) -> Vec<Diagnostic> {
        self.0.close()
    }
}

fn verified(
    loaded: &Loaded,
    work: Option<&DatabaseWork>,
    lease: &Lease,
    db: &fastgate_workspace::config::WorkerDatabase,
    width: u32,
) -> fastgate_diag::Result<u32> {
    use super::super::workers::{pools, selected};
    use fastgate_workspace::config::SuiteTool;
    let work = work.ok_or_else(|| refused("no database workers were reserved for this run"))?;
    let selection = &work.targets;
    if selection
        .iter()
        .any(|name| !loaded.config.runs.contains_key(name))
    {
        return Err(refused("the database worker selection changed"));
    }
    let found = selected(loaded, selection, work.filter.as_ref())
        .filter_map(|name| loaded.config.runs[name].kind.suite())
        .any(|suite| matches!(&suite.tool,SuiteTool::Pytest{database:Some(asked),..} if asked==db));
    let pool = pools(
        loaded,
        selection,
        work.checkers,
        work.filter.as_ref(),
        work.runner,
    )?
    .filter(|_| found && width > 0)
    .ok_or_else(|| refused("could not verify the worker database selection"))?;
    let containers = crate::commands::resources::funding::Budget::selected(
        loaded,
        selection,
        work.filter.as_ref(),
    )?;
    let share = containers.share(lease, pool.minimum()?)?;
    let split = pool.split(lease.memory().saturating_sub(share.bytes), lease.threads())?;
    if work.resources != share.bytes + split.resources
        || work.case_copies != share.case_copies
        || work.pool_bytes != split.resources
        || work.copies != split.copies
        || work.protected != split.protected
        || lease.external_memory() != split.external + share.bytes
    {
        return Err(refused(
            "the database servers are outside this run's reserved memory",
        ));
    }
    Ok(width.min(split.broker_workers))
}

fn refused(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause).boxed()
}
