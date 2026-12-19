//! Split a queue grant before any processes start. PostgreSQL runs in Docker,
//! outside the runner slice, so each server's hard limit comes out of that
//! slice's allowance. The queue keeps charging the entire original grant.
use crate::commands::run::selected_leaves;
use crate::frame::spec::Failure;
use crate::frame::worker::DatabaseWork;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::Lease;
use fastgate_schedule::Request;
use fastgate_workspace::config::{Loaded, RunKind, SuiteTool};

/// Allow the same amount per worker as the native Python runner.
const PROCESS: u64 = 1 << 30;

struct Pools {
    controllers: u64,
    shard: u64,
    widest: u32,
    shared: u64,
    mixed: bool,
}

fn pools(
    loaded: &Loaded,
    selection: &[String],
    checkers: bool,
) -> fastgate_diag::Result<Option<Pools>> {
    if loaded.project.database.is_empty() {
        return Ok(None);
    }
    let mut controllers = 0;
    let mut widest = 0;
    let mut mixed = checkers;
    // Equal ordinary server layouts share their Docker caps, even across distinct templates.
    let mut layouts = std::collections::BTreeSet::new();
    for (_, kind) in selected_leaves(&loaded.config, selection) {
        if let Some(suite) = kind.suite()
            && matches!(
                suite.tool,
                SuiteTool::Pytest {
                    database: Some(_),
                    ..
                }
            )
        {
            controllers += 1;
            widest = widest.max(suite.threads.map_or(15, |t| t.get().min(15)));
        } else {
            mixed = true;
            if let RunKind::Rust(test) = kind
                && let Some(name) = &test.database
            {
                let db = &loaded.project.database[name].value;
                layouts.insert((
                    &db.image.value,
                    &db.settings,
                    &db.initdb_args,
                    db.shards.value,
                ));
            }
        }
    }
    if controllers == 0 {
        return Ok(None);
    }
    let shared = layouts.iter().map(|layout| u64::from(layout.3)).sum();
    Ok(Some(Pools {
        controllers,
        widest,
        shared,
        mixed,
        shard: shard(loaded)?,
    }))
}

#[cfg(target_os = "linux")]
fn shard(loaded: &Loaded) -> fastgate_diag::Result<u64> {
    fastgate_db::Database::shard_memory(&loaded.global_db().memory)
}

#[cfg(not(target_os = "linux"))]
fn shard(_: &Loaded) -> fastgate_diag::Result<u64> {
    Err(fastgate_db::unavailable().into())
}

fn refused(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause.into()).boxed()
}

impl Pools {
    fn fixed(&self) -> u64 {
        // Keep room for a compiler in mixed selections, plus the shared database servers.
        self.shard
            .saturating_mul(self.shared)
            .saturating_add(if self.mixed { 2 * PROCESS } else { 0 })
    }

    fn minimum(&self) -> fastgate_diag::Result<u64> {
        self.shard
            .checked_add(PROCESS)
            .and_then(|bytes| bytes.checked_mul(2))
            .and_then(|bytes| bytes.checked_mul(self.controllers))
            .and_then(|bytes| bytes.checked_add(self.fixed()))
            .ok_or_else(|| refused("database worker memory exceeds the supported range"))
    }

    /// The base and every additional worker cost one shard and one Python process.
    fn split(&self, bytes: u64, threads: u32) -> fastgate_diag::Result<(u32, u64)> {
        let minimum = self.minimum()?;
        if bytes < minimum || threads == 0 {
            return Err(refused(format!(
                "database workers need at least {minimum} bytes and one thread, got {bytes} bytes and {threads} threads"
            )));
        }
        let room = (bytes - self.fixed()) / self.controllers;
        let workers = (room / (self.shard + PROCESS) - 1).min(u64::from(threads.min(self.widest)));
        // Leave at least half the mixed grant for compilation when it can support one worker.
        let servers = |n| (self.shared + (n + 1) * self.controllers) * self.shard;
        let mut n = workers;
        while self.mixed && n > 1 && servers(n) > bytes / 2 {
            n -= 1;
        }
        Ok((n as u32, servers(n)))
    }
}

pub(in crate::commands) fn require_room(
    loaded: &Loaded,
    selection: &[String],
    checkers: bool,
    request: &mut Request,
    queue: &fastgate_queue::Queue,
) -> Result<(), Failure> {
    if let Some(pool) = pools(loaded, selection, checkers)? {
        let minimum = pool.minimum()?;
        let (_, ceiling) = queue.stable_capacity(request)?;
        if minimum > ceiling {
            return Err(refused(format!(
                "database workers need {minimum} bytes but the memory ceiling is {ceiling} bytes"
            ))
            .into());
        }
        let base = (2 * pool.controllers + pool.shared) * pool.shard;
        request.ask.memory = request
            .ask
            .memory
            .saturating_add(base)
            .min(ceiling)
            .max(minimum);
        if let Some(growth) = &mut request.ask.grow {
            growth.per_thread = growth.per_thread.saturating_add(pool.shard).min(ceiling);
        }
    }
    Ok(())
}

pub(in crate::commands) fn reserve(
    loaded: &Loaded,
    selection: &[String],
    checkers: bool,
    lease: &mut Lease,
) -> Result<Option<DatabaseWork>, Failure> {
    let Some(pool) = pools(loaded, selection, checkers)? else {
        return Ok(None);
    };
    let (_, bytes) = pool.split(lease.memory(), lease.threads())?;
    lease.reserve_external_memory(bytes)?;
    Ok(Some(DatabaseWork {
        targets: selection.to_vec(),
        checkers,
    }))
}

#[cfg(target_os = "linux")]
pub(super) fn verified(
    loaded: &Loaded,
    work: Option<&DatabaseWork>,
    lease: &Lease,
    db: &fastgate_workspace::config::WorkerDatabase,
    width: u32,
) -> fastgate_diag::Result<u32> {
    let work = work.ok_or_else(|| refused("no database workers were reserved for this run"))?;
    let selection = &work.targets;
    if selection
        .iter()
        .any(|name| !loaded.config.runs.contains_key(name))
    {
        return Err(refused("the database worker selection changed"));
    }
    let found = selected_leaves(&loaded.config, selection)
        .filter_map(|(_, kind)| kind.suite())
        .any(|suite| matches!(&suite.tool,SuiteTool::Pytest{database:Some(asked),..} if asked==db));
    let pool = pools(loaded, selection, work.checkers)?
        .filter(|_| found && width > 0)
        .ok_or_else(|| refused("could not verify the worker database selection"))?;
    let (max, bytes) = pool.split(lease.memory(), lease.threads())?;
    if lease.external_memory() != bytes {
        return Err(refused(
            "the database servers are outside this run's reserved memory",
        ));
    }
    Ok(width.min(max))
}

#[test]
fn controller_memory_keeps_room_for_every_worker_and_controller() {
    let pools = Pools {
        controllers: 2,
        shard: 3 * PROCESS,
        widest: 8,
        shared: 0,
        mixed: false,
    };
    assert_eq!(pools.minimum().unwrap(), 16 * PROCESS);
    assert!(pools.split(16 * PROCESS - 1, 8).is_err());
    assert_eq!(pools.split(16 * PROCESS, 8).unwrap(), (1, 12 * PROCESS));
    assert_eq!(pools.split(32 * PROCESS, 8).unwrap(), (3, 24 * PROCESS));
    assert_eq!(pools.split(32 * PROCESS, 2).unwrap(), (2, 18 * PROCESS));
    assert!(
        Pools {
            shard: u64::MAX,
            ..pools
        }
        .minimum()
        .is_err()
    );
}

#[test]
fn mixed_runs_charge_rust_layouts_and_leave_room_to_compile() {
    let pools = Pools {
        controllers: 1,
        shard: 3 * PROCESS,
        widest: 8,
        shared: 1,
        mixed: true,
    };
    assert!(pools.split(13 * PROCESS - 1, 8).is_err());
    assert_eq!(pools.split(24 * PROCESS, 8).unwrap(), (2, 12 * PROCESS));
    assert_eq!(pools.split(16 * PROCESS, 8).unwrap(), (1, 9 * PROCESS));
}
