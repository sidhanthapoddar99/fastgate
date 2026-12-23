//! One controller and a fixed group of private database servers in the target's own grant.

use super::*;
use fastgate_diag::{Result, codes::db as code};

impl Database {
    /// The Docker memory ceiling of one shard, before a server is opened.
    pub fn shard_memory(limit: &str) -> Result<u64> {
        crate::docker::total_memory(limit, 1)
    }

    /// The combined Docker limit, in bytes, for the controller and all its workers.
    /// The runner needs its own memory in addition to this.
    pub fn worker_memory(&self, count: u32) -> Result<u64> {
        if self.server.shards != 1 || !(1..=15).contains(&count) {
            return Err(invalid(
                "database workers need one shared shard and 1 to 15 workers",
            ));
        }
        if self.before_rename.is_some() || self.after_copy.is_some() || self.before_drop.is_some() {
            return Err(invalid(
                "database workers cannot run per-case copy or drop hooks",
            ));
        }
        crate::docker::total_memory(&self.server.memory, 1 + count as u16)
    }
}

impl Target {
    /// Open an ordinary controller database and one private CREATEDB login per worker.
    /// The controller gets DATABASE_URL and the worker URLs in index order, separated by
    /// spaces in `worker_env`. The caller must retire the workers before calling [Self::close].
    /// A database a worker creates and leaves stays until [Self::close] removes the workers'
    /// private servers whole, because those servers serve this run alone. A copy on a server
    /// others share is never dropped with a database its role owns: its cleanup refuses instead.
    pub fn open_workers(
        db_dir: &Path,
        db: &Database,
        share: (&Lease, BorrowerMaintenance),
        env: BTreeMap<String, String>,
        until: Instant,
        (count, worker_env): (u32, &str),
        unfinished: impl FnOnce(Self),
    ) -> Result<(Self, Bound)> {
        let memory = db.worker_memory(count)?;
        if count > share.0.threads() || memory > share.0.external_memory() {
            return Err(invalid(
                "the database workers exceed the run's thread or external memory grant",
            ));
        }
        check_env(db, &env, worker_env)?;
        Self::start(
            db_dir,
            db,
            share,
            Within {
                env: fastgate_base::env::LaunchEnv {
                    set: env,
                    ..Default::default()
                },
                until,
                stranded: Default::default(),
                unended: Default::default(),
            },
            (0..count).map(|i| format!("worker-{i}")).collect(),
            |file| bindings(file, worker_env),
            unfinished,
        )
    }
}

fn check_env(db: &Database, env: &BTreeMap<String, String>, name: &str) -> Result<()> {
    if !fastgate_base::env::worker_urls_name(name)
        || env.keys().any(|key| key.eq_ignore_ascii_case(name))
    {
        return Err(invalid(
            "the worker URL variable must have a valid, unused name",
        ));
    }
    if let Some(why) = fastgate_base::env::worker_database_env_error(&db.env, name) {
        return Err(invalid(why));
    }
    Ok(())
}

fn invalid(cause: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause).boxed()
}

fn bindings(file: &RunFile, worker_env: &str) -> Result<Bound> {
    let open = |case: &str| lifecycle::open(file, Some(case), By::Handout, std::process::id());
    let base = open("controller")?;
    let mut bound = base.bound;
    // Different clients combine libpq defaults with explicit URLs differently. A controller
    // database name or search path can override even a fully qualified worker URL, so each URL
    // carries its own copy's search path instead.
    bound.set.retain(|key, _| !key.starts_with("PG"));
    bound.set.insert("DATABASE_URL".into(), base.urls.url());
    let urls = file
        .createdb_cases
        .iter()
        .map(|case| open(case).map(|worker| worker.urls.url()))
        .collect::<Result<Vec<_>>>()?;
    bound.set.insert(worker_env.into(), urls.join(" "));
    Ok(bound)
}
