//! Templates: a database migrated once per migration set, which every copy starts from.
//!
//! A template is built under an advisory lock taken in the management database, into a temporary
//! `fgb_` name. A trial copy of it is renamed as a case's copy would be and scanned for the old
//! schema names, then the build is sealed: closed to connections, marked a template, and published
//! by renaming it to its `fgt_` name, so a final name is always a finished template. A killed build
//! leaves only `fgb_` databases, which the next build of the same key drops under the same lock.

mod build;
mod ownership;
mod scan;

pub use build::server_url;
pub use scan::scan_sql;

use crate::ident::{self, Identity};
use crate::lock;
use crate::runfile::RunFile;
use crate::server::{Server, sql_error};
use crate::spec::Database;
use crate::wire::{Conn, ident as q, literal};
use fastgate_diag::{Diagnostic, codes::db as code};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const KEY_FORMAT: &str = "fast-gate-db template 6";
const KEY_LEN: usize = 24;
const SEALED: &str = "fast-gate sealed template";

/// Proof of a sealed database, as seen by the broker in the database catalog.
pub(crate) fn sealed_sql() -> String {
    format!(
        "(NOT datallowconn AND NOT datistemplate AND datdba = (SELECT oid FROM pg_roles WHERE rolname = current_user)
          AND COALESCE(starts_with(shobj_description(oid, 'pg_database'), {}), false))",
        literal(&format!("{SEALED} ")),
    )
}

/// How long a run waits for another run's build of the same template.
const BUILD_WAIT: Duration = Duration::from_secs(1800);

/// The variables of the caller's environment a build may see, besides `build-env`. They locate tools
/// and the user; every other variable is cleared, so two worktrees with different exports build the
/// same template under the same key.
pub const BUILD_PASSES: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "TMPDIR"];

/// The variables of the caller's environment that change what a build makes, so the key hashes their
/// values: the build sees them as they are.
pub const BUILD_KEYED: &[&str] = &["LANG", "LC_ALL", "LC_COLLATE", "LC_CTYPE", "TZ"];

/// The variables a build of `db` starts with, as far as they are known before it has a server:
/// this process's in `BUILD_PASSES` and `BUILD_KEYED`, then `build-env` expanded as the build
/// expands it. `None` for a variable whose value depends on the build's server, database or
/// schema, which nothing before the build can know. For finding the file the build starts.
pub fn known_build_env(db: &Database) -> BTreeMap<String, Option<String>> {
    let mut env: BTreeMap<String, Option<String>> = BUILD_PASSES
        .iter()
        .chain(BUILD_KEYED)
        .filter_map(|name| Some(((*name).to_owned(), Some(std::env::var(name).ok()?))))
        .collect();
    let urls = |seen: &str| crate::spec::Urls {
        server: format!("postgresql://{seen}"),
        database: seen.to_owned(),
        schemas: (0..db.schemas.len())
            .map(|i| format!("{seen}{i}"))
            .collect(),
        root: db.project_root.clone(),
        container: Some(format!("{seen}-container")),
    };
    let (one, two) = (urls("a"), urls("b"));
    for (name, value) in &db.build_env {
        let known = match (one.expand(value), two.expand(value)) {
            (Ok(one), Ok(two)) => (one == two).then_some(one),
            _ => None,
        };
        env.insert(name.clone(), known);
    }
    env
}

/// The template's key: its inputs by content, every word of the build command that names a file in
/// the project and that file's content, the build's variables and the keyed part of its
/// environment, the schema names, the server identity and this fastgate's version. A project with
/// no inputs has no key, because a changed migration would then reuse a stale template.
pub fn key(db: &Database, identity: &Identity) -> fastgate_diag::Result<String> {
    if db.inputs.is_empty() {
        return Err(failed(format!(
            "`[database.{}]` names no inputs, so a changed migration could reuse a stale template",
            db.name
        )));
    }
    let mut h = Sha256::new();
    let mut part = |tag: u8, text: &str| {
        h.update([tag]);
        h.update((text.len() as u64).to_le_bytes());
        h.update(text);
    };
    part(0, KEY_FORMAT);
    part(1, env!("CARGO_PKG_VERSION"));
    part(2, identity.as_str());
    part(13, &db.project_id);
    db.schemas.iter().for_each(|s| part(3, s));
    db.build.iter().for_each(|a| part(4, a));
    for (k, v) in &db.build_env {
        part(5, k);
        part(6, v);
    }
    for k in BUILD_KEYED {
        part(11, k);
        part(12, &std::env::var(k).unwrap_or_default());
    }
    db.inputs.iter().for_each(|g| part(7, g));
    for (path, hash) in crate::inputs::hash_inputs(&db.project_root, &db.inputs)? {
        part(8, &path);
        part(9, &hash);
    }
    for (word, hash) in crate::inputs::hash_named_files(&db.project_root, &db.build)? {
        part(10, &word);
        part(9, &hash);
    }
    part(14, &program_revision(db.build_program.as_deref()));
    Ok(fastgate_base::hex::encode(h.finalize())[..KEY_LEN].to_owned())
}

/// The file the build starts, by its real place and its revision, so a tool upgraded in place
/// builds a new template although every word and input is the same. Empty when no file was found.
fn program_revision(program: Option<&std::path::Path>) -> String {
    let Some(program) = program else {
        return String::new();
    };
    let real = fastgate_base::path::canonical(program).unwrap_or_else(|_| program.to_owned());
    let revision = fastgate_base::fs::inspect::Identity::of_plain_file(&real);
    let revision = serde_json::to_string(&revision).unwrap_or_default();
    format!("{}\0{revision}", real.display())
}

/// What `ensure` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub name: String,
    /// The build's time, or `None` when the template was already there.
    pub built_ms: Option<u64>,
}

impl Ready {
    fn found(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            built_ms: None,
        }
    }
}

/// The template `name` on shard `shard`, built first when absent, by a caller outside a session:
/// the build may hold as many connections as one case of `db`.
pub fn ensure(
    server: &Server,
    shard: usize,
    db: &Database,
    name: &str,
) -> fastgate_diag::Result<Ready> {
    ensure_in(server, shard, db, name, None)
}

/// As [`ensure`], for the session of `file`. Its build holds one case's room on the server while it
/// runs when its cases reserve their own, because a migration tool opens a pool as a case does; the
/// turn is let go while that room is waited for, then taken again and the template looked for
/// again. Its waits, for another run's build and for the broker's places, and its build end at the
/// target's deadline.
pub(crate) fn ensure_in(
    server: &Server,
    shard: usize,
    db: &Database,
    name: &str,
    file: Option<&RunFile>,
) -> fastgate_diag::Result<Ready> {
    let until = file
        .and_then(|f| f.within.as_ref())
        .map(|within| within.until);
    let port = server.record.shards[shard].port;
    let turn_held = turn(port, name, until)?;
    let mut mgmt = locked_build(server, shard, name, until)?;
    unchanged_inputs(db, server, name)?;
    if exists(&mut mgmt, name, &server.password)? {
        return Ok(Ready::found(name));
    }
    let Some(file) = file.filter(|f| crate::capacity::per_case(f)) else {
        let _turn = turn_held;
        return build_new(server, (shard, &mut mgmt), db, name, until);
    };
    // The room is waited for holding neither a place nor the turn: cases give theirs back through
    // a place, and a session that holds room may itself wait for this turn.
    drop((mgmt, turn_held));
    crate::capacity::when_free(file.within.as_ref(), || {
        let mut mgmt = file.management(shard).map_err(|e| reach(&e))?;
        crate::capacity::take(file, &mut mgmt, None)
    })?;
    let built = turn(port, name, until).and_then(|_turn| {
        let mut mgmt = locked_build(server, shard, name, until)?;
        match exists(&mut mgmt, name, &server.password)? {
            true => Ok(Ready::found(name)),
            false => build_new(server, (shard, &mut mgmt), db, name, until),
        }
    });
    // Given back on a connection of its own, so a build that broke its connection still returns it.
    let returned = file
        .management(shard)
        .map_err(|e| reach(&e))
        .and_then(|mgmt| crate::capacity::before_return(file, mgmt, None))
        .and_then(|mgmt| crate::capacity::give_back(file, mgmt));
    built.and_then(|ready| returned.map(|()| ready))
}

/// The turn to build the template `name` on the server at `port`, waited for until `until`.
fn turn(port: u16, name: &str, until: Option<Instant>) -> fastgate_diag::Result<lock::Held> {
    crate::server::admin::build_turn(port, name, until).map_err(|e| {
        let why = format!("could not wait for template {name}'s build: {e}");
        let code = match e.kind() {
            std::io::ErrorKind::TimedOut => &code::SERVER_FULL,
            _ => &code::TEMPLATE_FAILED,
        };
        Diagnostic::error(code, why).boxed()
    })
}

fn reach(e: &crate::wire::PgError) -> Box<Diagnostic> {
    sql_error("reach the management database", e)
}

/// A management connection of `shard` that holds the build lock of the template `name`.
fn locked_build(
    server: &Server,
    shard: usize,
    name: &str,
    until: Option<Instant>,
) -> fastgate_diag::Result<Conn> {
    let mut mgmt = server
        .management_until(shard, until)
        .map_err(|e| reach(&e))?;
    wait_build_lock(&mut mgmt, name, BUILD_WAIT)?;
    Ok(mgmt)
}

/// Builds and seals the template `name`, from `template1`, so it starts with what the server's
/// image gives every new database. The build signs in as the builder, a superuser, so a migration
/// may create what only a superuser can, such as an extension or an event trigger, as it does on
/// the project's own image; the server holds no superuser to a connection limit, so the room it was
/// given counts what it declares, not what it can open.
fn build_new(
    server: &Server,
    (shard, mgmt): (usize, &mut Conn),
    db: &Database,
    name: &str,
    until: Option<Instant>,
) -> fastgate_diag::Result<Ready> {
    let started = Instant::now();
    let inputs = crate::inputs::Watch::start(db)?;
    unchanged_inputs(db, server, name)?;
    drop_stale_builds(mgmt, name, &server.password)?;
    let build = build_name(name, "")?;
    mgmt.execute(&format!(
        "CREATE DATABASE {} TEMPLATE template1 ALLOW_CONNECTIONS false",
        q(&build)
    ))
    .map_err(|e| sql_error("create the template's build database", &e))?;
    ownership::mark(mgmt, &build, &server.password, false)?;
    let outcome = mgmt
        .execute(&crate::roles::build_sql(&build))
        .map_err(|e| sql_error("restrict the template's build database", &e))
        .and_then(|()| build::migrate(server, shard, db, (&build, name), until))
        .and_then(|()| scan::scan(server, shard, mgmt, db, &build, name))
        .and_then(|()| unchanged_inputs(db, server, name))
        .and_then(|()| inputs.unchanged(db));
    if let Err(e) = outcome {
        let _ = drop_database(mgmt, &build, &server.password);
        return Err(e);
    }
    build::seal(mgmt, &build, name, &server.password)?;
    Ok(Ready {
        name: name.to_owned(),
        built_ms: Some(fastgate_base::time::millis(started.elapsed())),
    })
}

/// The key again after the build: an input edited while the build ran would otherwise seal new
/// content under the old key, for every worktree that still has the old content.
fn unchanged_inputs(db: &Database, server: &Server, name: &str) -> fastgate_diag::Result<()> {
    let after = ident::template_name(&key(db, &server.identity)?);
    if after == name {
        return Ok(());
    }
    Err(failed(format!(
        "an input of `[database.{}]` changed while its template was built, so the build was dropped; run again",
        db.name
    )))
}

/// The per-template advisory lock, tried every 100 ms until `wait` passes, so a long build by
/// another run never trips a socket's read timeout, and a waiting run says once that it waits.
pub fn wait_build_lock(mgmt: &mut Conn, name: &str, wait: Duration) -> fastgate_diag::Result<()> {
    let sql = format!("SELECT pg_try_advisory_lock({})", build_lock_key(name));
    let deadline = Instant::now() + wait;
    let mut said = false;
    loop {
        let rows = mgmt
            .query(&sql)
            .map_err(|e| sql_error("take the template's build lock", &e))?;
        if rows.first().and_then(|r| r[0].as_deref()) == Some("t") {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(failed(format!(
                "another run built template {name} for longer than {} s",
                wait.as_secs()
            )));
        }
        if !said {
            eprintln!("fastgate: waiting for another run to finish building template {name}");
            said = true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether the final name holds a sealed database. Unsealed broker artifacts can be replaced
/// under the build lock. A database owned by someone else stays untouched.
fn exists(mgmt: &mut Conn, name: &str, password: &str) -> fastgate_diag::Result<bool> {
    let Some(artifact) = ownership::lookup(mgmt, name)? else {
        return Ok(false);
    };
    if !artifact.owned(password) {
        return Err(failed(format!(
            "refused to use the template name {name}: it has no broker ownership proof"
        )));
    }
    if artifact.sealed(password) {
        return Ok(true);
    }
    drop_database(mgmt, name, password)?;
    Ok(false)
}

/// A fresh `fgb_` name for the template `name`, with `tail` after its random part.
fn build_name(name: &str, tail: &str) -> fastgate_diag::Result<String> {
    let suffix =
        crate::wire::random_hex(4).map_err(|e| failed(format!("no random suffix: {e}")))?;
    Ok(format!("{}{suffix}{tail}", build_prefix(name)?))
}

/// What the names of the template `name`'s builds start with.
fn build_prefix(name: &str) -> fastgate_diag::Result<String> {
    let key = name
        .strip_prefix(ident::TEMPLATE_PREFIX)
        .ok_or_else(|| failed(format!("{name} is not a template's name")))?;
    Ok(format!("{}{key}_", ident::BUILD_PREFIX))
}

/// Builds of this key that a killed builder left. The caller holds the key's lock, so none is live.
fn drop_stale_builds(mgmt: &mut Conn, name: &str, password: &str) -> fastgate_diag::Result<()> {
    let prefix = build_prefix(name)?;
    let rows = mgmt
        .query(&format!(
            "SELECT datname FROM pg_database WHERE starts_with(datname, {})",
            literal(&prefix)
        ))
        .map_err(|e| sql_error("look for stale template builds", &e))?;
    for stale in rows.iter().filter_map(|r| r[0].as_deref()) {
        drop_database(mgmt, stale, password)?;
    }
    Ok(())
}

/// How long the build lock of a builder that was killed may take to come free.
const ENDED_BUILD_WAIT: Duration = Duration::from_secs(3);

/// Drop the builds of the template `name` that an ended builder left. The server frees that
/// builder's lock when it sees its connection closed. A lock still held after the wait is a live
/// builder's, and that one dropped every older build when it took the lock.
pub(crate) fn drop_ended_builds(
    mgmt: &mut Conn,
    name: &str,
    password: &str,
) -> fastgate_diag::Result<()> {
    const LOCK_NOT_AVAILABLE: &str = "55P03";
    let taken = mgmt
        .execute(&format!(
            "SET lock_timeout = {}",
            ENDED_BUILD_WAIT.as_millis()
        ))
        .and_then(|()| {
            mgmt.query(&format!(
                "SELECT pg_advisory_lock({})",
                build_lock_key(name)
            ))
        });
    match taken {
        Ok(_) => {
            // The limit was for the lock alone: a drop may wait longer.
            mgmt.execute("RESET lock_timeout")
                .map_err(|e| sql_error("end the lock's time limit", &e))?;
            drop_stale_builds(mgmt, name, password)
        }
        Err(crate::wire::PgError::Server { code, .. }) if code == LOCK_NOT_AVAILABLE => Ok(()),
        Err(e) => Err(sql_error("take the template's build lock", &e)),
    }
}

/// The SQL of the advisory lock key that every builder of the template `name` takes.
fn build_lock_key(name: &str) -> String {
    format!(
        "hashtextextended({}, 0)",
        literal(&format!("fastgate-template:{name}"))
    )
}

/// Drop a template, a build or a trial copy, unmarking it first when it is a template.
pub fn drop_database(mgmt: &mut Conn, name: &str, password: &str) -> fastgate_diag::Result<bool> {
    let Some(artifact) = ownership::lookup(mgmt, name)?.filter(|entry| entry.owned(password))
    else {
        return Ok(false);
    };
    if artifact.template {
        mgmt.execute(&format!("ALTER DATABASE {} IS_TEMPLATE false", q(name)))
            .map_err(|e| sql_error(&format!("unmark {name}"), &e))?;
    }
    mgmt.execute(&format!("DROP DATABASE {} WITH (FORCE)", q(name)))
        .map_err(|e| sql_error(&format!("drop {name}"), &e))?;
    Ok(true)
}

/// Bind the databases created by initdb and the image entrypoint to this fresh cluster.
pub(crate) fn mark_bootstrap(mgmt: &mut Conn, password: &str) -> fastgate_diag::Result<()> {
    for name in [
        "template0",
        "template1",
        "postgres",
        crate::ident::MANAGEMENT_DB,
    ] {
        ownership::mark(mgmt, name, password, false)?;
    }
    Ok(())
}

/// Verify that an existing catalog object belongs to this broker server.
pub(crate) fn owned(mgmt: &mut Conn, name: &str, password: &str) -> fastgate_diag::Result<bool> {
    Ok(ownership::lookup(mgmt, name)?.is_some_and(|entry| entry.owned(password)))
}

/// Unpublish the template `name` with one rename back to an `fgb_` name, then drop it. A crash after
/// the rename leaves a dead build, which `gc` drops, never a final name that is not a template.
pub fn retire(mgmt: &mut Conn, name: &str, password: &str) -> fastgate_diag::Result<bool> {
    if !owned(mgmt, name, password)? {
        return Ok(false);
    }
    let gone = build_name(name, "_gone")?;
    mgmt.execute(&format!(
        "ALTER DATABASE {} RENAME TO {}",
        q(name),
        q(&gone)
    ))
    .map_err(|e| sql_error(&format!("unpublish {name}"), &e))?;
    drop_database(mgmt, &gone, password)
}

fn failed(cause: String) -> Box<Diagnostic> {
    Diagnostic::error(&code::TEMPLATE_FAILED, cause).boxed()
}

#[cfg(test)]
mod name_tests {
    use super::build_prefix;

    #[test]
    fn only_a_templates_name_has_builds() {
        assert_eq!(build_prefix("fgt_key").expect("a template"), "fgb_key_");
        for other in ["", "fg", "app", "fgb_key_1"] {
            assert!(build_prefix(other).is_err(), "{other}");
        }
    }
}
