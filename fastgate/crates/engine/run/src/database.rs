//! The test databases that a target's cases run on. The CLI registers who makes them, so this crate
//! and the languages know no server.

mod target;

pub use target::{TargetDatabase, on_copy};

use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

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

    /// The cases among `failed`, by the label their copy was made for, whose connection the server
    /// refused for the limit of their copy, each with the server's own line. Empty when the server
    /// cannot tell.
    fn refused(&self, _failed: &[Launched]) -> Vec<Refused> {
        Vec::new()
    }

    /// Ends the session with every copy that is left, and says what it could not end. A later call
    /// does nothing.
    fn close(&self) -> Vec<Diagnostic>;
}

/// A launch whose case failed: its copy, the case it ran, and when it started and ended. Only a
/// refusal of that copy between the two is the case's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    pub copy: String,
    pub case: String,
    pub from: SystemTime,
    pub to: SystemTime,
}

/// Whose limit a refused connection met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The copy's own role, so `connections-per-case`.
    Role,
    /// The database's or the whole server's, so `[db] max-connections`.
    Server,
}

/// The server's refusal of one failed launch's connection, with the server's own line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub launch: Launched,
    pub limit: Limit,
    pub line: String,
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
    /// listing of its tests: it takes away every variable that the launch starting from `env`
    /// sees and that leads to a database, by the rule that binds a copy.
    pub fn none(env: &fastgate_base::env::LaunchEnv) -> Self {
        Self::none_over(env, std::env::vars_os())
    }

    /// The same over `inherited`, fastgate's own variables. A value that is not text is judged by
    /// its text part, and a name that is not text leads nowhere a database name could.
    fn none_over(
        env: &fastgate_base::env::LaunchEnv,
        inherited: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        let ambient = env.inherits(inherited).filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            let value = value.to_string_lossy().into_owned();
            (!env.set.contains_key(&name)).then_some((name, value))
        });
        let removed = env
            .set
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A launch bound to no database loses every variable that leads to one, the target's and
    /// fastgate's own alike, and keeps the rest. A strict launch inherits nothing to take away, and a
    /// value that is not text is read, not a reason to stop.
    #[test]
    fn a_binding_to_no_database_takes_away_every_connection() {
        use fastgate_base::env::LaunchEnv;
        use std::os::unix::ffi::OsStringExt;
        let set = BTreeMap::from([
            ("DATABASE_URL".to_owned(), "postgres://dev/dev".to_owned()),
            ("OTHER".to_owned(), "postgres://u:p@h/d".to_owned()),
            ("OWN".to_owned(), "own".to_owned()),
        ]);
        let not_text = OsString::from_vec(vec![b'x', 0xff]);
        let inherited = || {
            [
                (OsString::from("PGSERVICE"), OsString::from("dev")),
                (OsString::from("ODD"), not_text.clone()),
            ]
        };
        let names = |env: &LaunchEnv| Copy::none_over(env, inherited()).removed;
        let inheriting = LaunchEnv {
            set: set.clone(),
            ..LaunchEnv::default()
        };
        assert_eq!(names(&inheriting), ["DATABASE_URL", "OTHER", "PGSERVICE"]);
        let strict = LaunchEnv {
            set,
            isolated: true,
            removed: Vec::new(),
        };
        assert_eq!(names(&strict), ["DATABASE_URL", "OTHER"]);
    }
}
