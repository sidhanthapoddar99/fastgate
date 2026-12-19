//! The test databases that a target's cases run on. The CLI registers who makes them, so this crate
//! and the languages know no server.

mod target;

pub use target::{TargetDatabase, on_copy};

use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// Who serves the databases that the project's config declares.
pub trait Databases: Sync {
    /// One digest of what the database `name` gives a case: the content of its template, its hooks
    /// and its variables, and the image that answers. An error when that cannot be told, so a pass
    /// that rests on it is neither kept nor reused.
    fn state(&self, name: &str) -> Result<String, String>;

    /// Opens a controller and one private server per admitted worker. This
    /// path is optional on hosts without the broker.
    fn workers(
        &self,
        _database: &fastgate_workspace::config::WorkerDatabase,
        _env: &BTreeMap<String, String>,
        _width: u32,
        _until: Instant,
    ) -> fastgate_diag::Result<Workers> {
        Err(Diagnostic::error(
            &fastgate_diag::codes::run::CANNOT_START,
            "the database worker service is unavailable on this host",
        )
        .boxed())
    }

    /// Opens one session of the database `name`, inside the share of the machine that the run has.
    /// `env` is what the target's launches start from, which the copies' hooks start from too. It
    /// waits for room on the server until `until`.
    fn open(
        &self,
        name: &str,
        env: &fastgate_base::env::LaunchEnv,
        until: Instant,
    ) -> fastgate_diag::Result<Arc<dyn Session>>;
}

/// One target's open session.
pub trait Session: Send + Sync {
    /// A fresh copy for `case` alone, once the server has a place for it. None once a copy of the
    /// session was stranded, and a copy that waits for a place then stops waiting.
    fn copy(&self, case: &str) -> fastgate_diag::Result<Copy>;

    /// Drops the copy, whose case has ended with every process of it, trying twice. A copy that
    /// cannot be dropped either time is stranded: its reservation may hold the server's room.
    fn drop(&self, copy: &Copy) -> fastgate_diag::Result<()>;

    /// Ends the session with every copy that is left, and says what it could not end. A later call
    /// does nothing.
    fn close(&self) -> Vec<Diagnostic>;
}

/// A case's own copy.
pub struct Copy {
    pub name: String,
    /// The variables that lead to the copy.
    pub set: BTreeMap<String, String>,
    /// The variables of the target that lead to another database, which the case must not see.
    pub removed: Vec<String>,
}

impl Copy {
    /// A binding to no database, for a launch of a database target that gets no copy, such as the
    /// listing of its tests: it takes away every variable of `env` and of fastgate's own that leads
    /// to a database, by the rule that binds a copy.
    pub fn none(env: &BTreeMap<String, String>) -> Self {
        let ambient = std::env::vars().filter(|(name, _)| !env.contains_key(name));
        let removed = env
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .chain(ambient)
            .filter(|(name, value)| fastgate_base::env::leads_to_database(name, value))
            .map(|(name, _)| name)
            .collect();
        Self {
            name: String::new(),
            set: BTreeMap::new(),
            removed,
        }
    }
}

/// A controller uses one binding for its entire process tree. The session
/// remains open until those processes are retired.
pub struct Workers {
    pub count: u32,
    pub binding: Copy,
    pub session: Arc<dyn Session>,
}

/// A launch bound to no database loses every variable that leads to one, the target's and
/// fastgate's own alike, and keeps the rest.
#[cfg(test)]
#[test]
fn a_binding_to_no_database_takes_away_every_connection() {
    let env = BTreeMap::from([
        ("DATABASE_URL".to_owned(), "postgres://dev/dev".to_owned()),
        ("OTHER".to_owned(), "postgres://u:p@h/d".to_owned()),
        ("PGSERVICE".to_owned(), "dev".to_owned()),
        ("OWN".to_owned(), "own".to_owned()),
    ]);
    let none = Copy::none(&env);
    assert!(none.set.is_empty());
    for name in ["DATABASE_URL", "OTHER", "PGSERVICE"] {
        assert!(none.removed.iter().any(|gone| gone == name), "{name}");
    }
    assert!(!none.removed.iter().any(|gone| gone == "OWN"));
}
