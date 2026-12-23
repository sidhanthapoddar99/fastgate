//! A shared server stops itself once no run has held it for its idle time, so a server outlives
//! neither its runs nor the home that started it: a temporary home deleted after a run takes its
//! records with it, and no later command could reach the server again.
//!
//! The proof lives in the server, never in the home. Every process that joins the server, the run's
//! starter and the command it admits alike, holds a connection of its own in the management
//! database, as `fastgate_holder`, with a shared advisory lock on [`KEY`], from its join until it
//! lets go. A process that dies ends its connection, and PostgreSQL lets its lock go. The server's
//! last use is a row there too: a process that joins or lets go marks it now.
//!
//! A watcher inside each shard's container asks the server when it may stop: never while a run
//! holds the lock, and only once the idle time has passed since the last use. It then marks the
//! server retiring in the same transaction that proved it free, and stops PostgreSQL, so Docker
//! removes the container and its memory. A process that joins reads that mark under the same row
//! lock, so it never joins a server that is going: it waits for the shards that stop and starts the
//! server again.

use crate::docker;
use crate::server::{Record, USER, sql_error};
use crate::wire::{Conn, PgError, Target, literal};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::time::{Duration, Instant};

/// The login a run holds the server with. It may only connect to the management database and call
/// the hold and the release. The rooms of the cases leave out each of its connections.
pub(crate) const HOLDER: &str = "fastgate_holder";

/// The advisory lock every holder takes shared and the watcher exclusive: `fastgate` in ASCII.
pub(crate) const KEY: i64 = 0x0066_6173_7467_6174;

/// The idle time of a server that no run's settings name, such as one a test starts directly.
pub(crate) const DEFAULT_IDLE: Duration = Duration::from_secs(30 * 60);

/// The owners' row and the functions that read and write it, in the management database. Safe to
/// run again. `idle` is the server's idle time until a run holds it with its own.
pub(crate) fn schema_sql(idle: Duration) -> String {
    let key = KEY;
    format!(
        "CREATE TABLE IF NOT EXISTS fastgate_owner (
           one boolean PRIMARY KEY DEFAULT true CHECK (one),
           used_at timestamptz NOT NULL DEFAULT now(),
           idle_seconds integer NOT NULL,
           retiring boolean NOT NULL DEFAULT false
         );
         INSERT INTO fastgate_owner (idle_seconds) VALUES ({idle}) ON CONFLICT DO NOTHING;
         CREATE OR REPLACE FUNCTION fastgate_hold(idle integer) RETURNS boolean
           LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $f$
           BEGIN
             IF NOT pg_try_advisory_lock_shared({key}) THEN RETURN false; END IF;
             UPDATE fastgate_owner
               SET used_at = now(), idle_seconds = coalesce(idle, idle_seconds)
               WHERE NOT retiring;
             IF NOT FOUND THEN
               PERFORM pg_advisory_unlock_shared({key});
               RETURN false;
             END IF;
             RETURN true;
           END $f$;
         CREATE OR REPLACE FUNCTION fastgate_release() RETURNS void
           LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, public AS $f$
             UPDATE fastgate_owner SET used_at = now() WHERE NOT retiring
           $f$;
         CREATE OR REPLACE FUNCTION fastgate_retire() RETURNS integer
           LANGUAGE plpgsql SET search_path = pg_catalog, public AS $f$
           DECLARE
             o fastgate_owner;
             left_s double precision;
           BEGIN
             SELECT * INTO o FROM fastgate_owner FOR UPDATE;
             IF o.retiring THEN RETURN 0; END IF;
             IF NOT pg_try_advisory_xact_lock({key}) THEN
               RETURN greatest(o.idle_seconds, 1);
             END IF;
             left_s := extract(epoch FROM o.used_at
               + make_interval(secs => o.idle_seconds) - clock_timestamp());
             IF left_s > 0 THEN RETURN greatest(ceil(left_s)::integer, 1); END IF;
             UPDATE fastgate_owner SET retiring = true;
             RETURN 0;
           END $f$;
         REVOKE ALL ON FUNCTION fastgate_hold(integer), fastgate_release(), fastgate_retire()
           FROM PUBLIC;",
        idle = seconds(idle),
    )
}

/// The holder's login and what it may do, with the server's `password`. Run after
/// [`schema_sql`].
pub(crate) fn holder_sql(password: &str) -> String {
    let h = crate::wire::ident(HOLDER);
    let m = crate::wire::ident(crate::ident::MANAGEMENT_DB);
    format!(
        "CREATE ROLE {h} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD {pw};
         GRANT CONNECT ON DATABASE {m} TO {h};
         GRANT EXECUTE ON FUNCTION fastgate_hold(integer), fastgate_release() TO {h};",
        pw = literal(password),
    )
}

fn seconds(idle: Duration) -> i32 {
    i32::try_from(idle.as_secs()).unwrap_or(i32::MAX)
}

/// A process's hold on every shard of its server, from its join until it lets go. Dropping it marks
/// the server used and lets go; a process that dies lets go without the mark.
pub(crate) struct Holder(Vec<Conn>);

impl std::fmt::Debug for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Holder").field(&self.0.len()).finish()
    }
}

/// What a process that joins a server finds.
pub(crate) enum Hold {
    /// Held on every shard; `None` for a server made for one run alone, which that run stops.
    Held(Option<Holder>),
    /// These shards' containers stopped themselves, or are stopping, so the server cannot be held.
    Retiring(Vec<String>),
}

/// Who takes a hold.
#[derive(Clone, Copy)]
pub(crate) enum Hand {
    /// The command that a run admits. The run's reservation has room for its hold.
    Admitted,
    /// A process that comes to the server on its own, so its hold needs room beside what the runs
    /// reserved.
    Coming(Coming),
}

/// What a process that comes to a server asks of it.
#[derive(Clone, Copy)]
pub(crate) struct Coming {
    /// How long the server stays without a run once this one held it.
    pub(crate) idle: Duration,
    /// The connections that one case may hold, for a session whose cases reserve their own.
    pub(crate) case: Option<u32>,
    /// Until when it waits for room; for a minute when `None`.
    pub(crate) until: Option<Instant>,
}

impl Holder {
    /// Hold the server of `record`, whose folder is `dir`, on each shard. A hold that some shards
    /// refuse holds none. Room for it is waited for as cases end, as a run waits for its own.
    pub(crate) fn take(
        (dir, record, password): (&Path, &Record, &str),
        hand: Hand,
    ) -> fastgate_diag::Result<Hold> {
        if record.dedicated {
            return Ok(Hold::Held(None));
        }
        let until = match hand {
            Hand::Admitted => None,
            Hand::Coming(coming) => coming.until,
        };
        crate::capacity::when_free_by(until, || match hand {
            Hand::Admitted => Self::try_take(record, password, None),
            Hand::Coming(coming) => Self::come((dir, record, password), coming),
        })
    }

    /// The broker's connections come before the admissions lock, as in every reservation, and
    /// each hold is counted from its sign-in on, under that lock.
    fn come(
        (dir, record, password): (&Path, &Record, &str),
        coming: Coming,
    ) -> fastgate_diag::Result<Hold> {
        let mut shards = Vec::with_capacity(record.shards.len());
        let mut retiring = Vec::new();
        for shard in &record.shards {
            let mut target =
                crate::server::target(shard.port, password, crate::ident::MANAGEMENT_DB);
            target.until = coming.until;
            match Conn::connect(&target) {
                Ok(conn) => shards.push(conn),
                Err(e) if stops(&e) => retiring.push(shard.container_id.clone()),
                Err(e) => return Err(sql_error("reach the management database", &e)),
            }
        }
        if !retiring.is_empty() {
            return Ok(Hold::Retiring(retiring));
        }
        let _held = crate::capacity::lock_admissions(dir)?;
        for conn in &mut shards {
            crate::capacity::check_hold(conn, coming.case)?;
        }
        Self::try_take(record, password, Some(coming.idle))
    }

    /// Holds each shard, with the process's `idle` time, or the one the server has when `None`.
    fn try_take(
        record: &Record,
        password: &str,
        idle: Option<Duration>,
    ) -> fastgate_diag::Result<Hold> {
        let call = format!(
            "SELECT fastgate_hold({})",
            idle.map_or_else(|| "NULL".into(), |idle| seconds(idle).to_string())
        );
        let mut held = Vec::with_capacity(record.shards.len());
        let mut retiring = Vec::new();
        for shard in &record.shards {
            match hold(shard, password, &call)? {
                Shard::Held(conn) => held.push(conn),
                Shard::Retiring => retiring.push(shard.container_id.clone()),
                Shard::Full => {
                    return Err(Diagnostic::error(
                        &code::SERVER_FULL,
                        format!("{} has no free connection to hold it with", shard.container),
                    )
                    .boxed());
                }
            }
        }
        if !retiring.is_empty() {
            return Ok(Hold::Retiring(retiring));
        }
        Ok(Hold::Held(Some(Self(held))))
    }
}

/// Whether the server refused a sign-in because it stops. It says so in English, because the
/// broker starts it with `lc_messages=C`. The same code while it starts up is not that.
pub(crate) fn stops(e: &PgError) -> bool {
    matches!(e, PgError::Server { code, message }
        if code == "57P03" && message.contains("shutting down"))
}

/// One shard's answer to a hold.
enum Shard {
    Held(Conn),
    Retiring,
    Full,
}

fn hold(shard: &crate::server::Shard, password: &str, call: &str) -> fastgate_diag::Result<Shard> {
    let what = "hold the test server for this run";
    let mut conn = match Conn::connect(&target(shard, password)) {
        Ok(conn) => conn,
        Err(e) if stops(&e) => return Ok(Shard::Retiring),
        // Every connection a non-superuser may take is in use.
        Err(PgError::Server { code, .. }) if code == "53300" => return Ok(Shard::Full),
        Err(e) => return Err(sql_error(what, &e)),
    };
    let rows = conn.query(call).map_err(|e| sql_error(what, &e))?;
    let held = rows
        .first()
        .and_then(|r| r.first())
        .and_then(Option::as_deref)
        == Some("t");
    Ok(if held {
        Shard::Held(conn)
    } else {
        Shard::Retiring
    })
}

impl Drop for Holder {
    fn drop(&mut self) {
        for conn in &mut self.0 {
            // A release that fails leaves the last use at the run's start: the server stops once
            // the idle time has passed since then, as after a run that died.
            let _ = conn.execute("SELECT fastgate_release()");
        }
    }
}

fn target(shard: &crate::server::Shard, password: &str) -> Target {
    let mut target = crate::server::target(shard.port, password, crate::ident::MANAGEMENT_DB);
    target.user = HOLDER.into();
    target
}

/// What the watcher runs in the container: it asks the server when it may stop, sleeps until then,
/// and stops PostgreSQL when the answer is now. A question that fails is asked again a minute
/// later; the watcher ends with the container.
fn script() -> String {
    format!(
        "while :; do \
           s=$(psql -XAtqw -h 127.0.0.1 -p 5432 -U {USER} -d {db} -c 'SELECT fastgate_retire()' 2>/dev/null); \
           case $s in 0) kill -INT 1; exit 0 ;; ''|*[!0-9]*) s=60 ;; esac; \
           sleep \"$s\"; \
         done",
        db = crate::ident::MANAGEMENT_DB,
    )
}

/// Starts the watcher in each shard of a shared server. An image without `sh` and `psql` gets a
/// warning: its server then stops only when fastgate runs again with this home.
pub(crate) fn watch(record: &Record, password: &str) -> fastgate_diag::Result<()> {
    if record.dedicated {
        return Ok(());
    }
    let script = script();
    for shard in &record.shards {
        if !docker::exec_detached(&shard.container_id, password, &script)? {
            eprintln!(
                "fastgate: warning: the image {} has no `sh` and `psql`, so its test server does \
                 not stop by itself; `fastgate db gc --stop` with this home stops it",
                record.image
            );
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watcher_stops_the_server_only_when_it_answers_now() {
        let script = script();
        assert!(script.contains("SELECT fastgate_retire()"), "{script}");
        assert!(script.contains("0) kill -INT 1"), "{script}");
        assert!(
            script.contains("*[!0-9]*) s=60"),
            "a failed question is asked again later, never read as now: {script}"
        );
    }

    #[test]
    fn the_holder_cannot_retire_the_server() {
        let sql = holder_sql("p");
        assert!(sql.contains("NOSUPERUSER"));
        assert!(!sql.contains("fastgate_retire"), "{sql}");
    }
}
