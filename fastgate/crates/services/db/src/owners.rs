//! A shared server stops itself once no run has held it for its idle time, so a server outlives
//! neither its runs nor the home that started it: a temporary home deleted after a run takes its
//! records with it, and no later command could reach the server again.
//!
//! The proof lives in the server, never in the home. Each run that registers holds a connection of
//! its own in the management database, as `fastgate_holder`, with a shared advisory lock on
//! [`KEY`]. A process that dies ends its connection, and PostgreSQL lets its lock go. The server's
//! last use is a row there too: a run that joins or lets go marks it now.
//!
//! A watcher inside each shard's container asks the server when it may stop: never while a run
//! holds the lock, and only once the idle time has passed since the last use. It then marks the
//! server retiring in the same transaction that proved it free, and stops PostgreSQL, so Docker
//! removes the container and its memory. A run that joins reads that mark under the same row lock,
//! so it never joins a server that is going: it waits for the container to stop and starts another.

use crate::docker;
use crate::server::{Record, Server, Shard, USER, sql_error};
use crate::wire::{Conn, Target, literal};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::time::Duration;

/// The login a run holds the server with. It may only connect to the management database and call
/// [`HOLD`] and the release; it is no superuser, so it never takes a slot the broker keeps.
pub(crate) const HOLDER: &str = "fastgate_holder";

/// The advisory lock every holder takes shared and the watcher exclusive: `fastgate` in ASCII.
pub(crate) const KEY: i64 = 0x0066_6173_7467_6174;

/// The idle time of a server that no run's settings name, such as one a test starts directly.
pub(crate) const DEFAULT_IDLE: Duration = Duration::from_secs(30 * 60);

/// The owners' row and the functions that read and write it, in the management database. Safe to
/// run again. `idle` is the server's idle time until a run joins with its own.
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
         CREATE OR REPLACE FUNCTION fastgate_join(idle integer) RETURNS boolean
           LANGUAGE sql SET search_path = pg_catalog, public AS $f$
             UPDATE fastgate_owner SET used_at = now(), idle_seconds = idle
             WHERE NOT retiring RETURNING true
           $f$;
         CREATE OR REPLACE FUNCTION fastgate_hold() RETURNS boolean
           LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $f$
           BEGIN
             IF NOT pg_try_advisory_lock_shared({key}) THEN RETURN false; END IF;
             UPDATE fastgate_owner SET used_at = now() WHERE NOT retiring;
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
         REVOKE ALL ON FUNCTION fastgate_join(integer), fastgate_hold(), fastgate_release(),
           fastgate_retire() FROM PUBLIC;",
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
         GRANT EXECUTE ON FUNCTION fastgate_hold(), fastgate_release() TO {h};",
        pw = literal(password),
    )
}

fn seconds(idle: Duration) -> i32 {
    i32::try_from(idle.as_secs()).unwrap_or(i32::MAX)
}

/// Marks the server used by a run that joins it, with that run's idle time, on a connection the
/// broker already holds. `false` when the server is retiring, and the run must not use it.
pub(crate) fn join(conn: &mut Conn, idle: Duration) -> Result<bool, crate::wire::PgError> {
    let rows = conn.query(&format!("SELECT fastgate_join({})", seconds(idle)))?;
    Ok(rows
        .first()
        .and_then(|row| row.first())
        .and_then(Option::as_deref)
        == Some("t"))
}

/// A run's hold on every shard of its server, from its registration until it ends. Dropping it
/// marks the server used and lets go; a process that dies lets go without the mark.
pub(crate) struct Holder(Vec<Conn>);

impl std::fmt::Debug for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Holder").field(&self.0.len()).finish()
    }
}

impl Holder {
    /// Hold `server` on each shard. A server made for one run alone is that run's to stop, and is
    /// not held.
    pub(crate) fn take(server: &Server) -> fastgate_diag::Result<Option<Self>> {
        if server.record.dedicated {
            return Ok(None);
        }
        let mut held = Vec::with_capacity(server.record.shards.len());
        for shard in &server.record.shards {
            let mut conn = Conn::connect(&target(shard, &server.password))
                .map_err(|e| sql_error("hold the test server for this run", &e))?;
            let rows = conn
                .query("SELECT fastgate_hold()")
                .map_err(|e| sql_error("hold the test server for this run", &e))?;
            if rows
                .first()
                .and_then(|r| r.first())
                .and_then(Option::as_deref)
                != Some("t")
            {
                return Err(Diagnostic::error(
                    &code::SERVER_NOT_READY,
                    format!(
                        "{} stopped itself while this run joined it",
                        shard.container
                    ),
                )
                .boxed());
            }
            held.push(conn);
        }
        Ok(Some(Self(held)))
    }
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

fn target(shard: &Shard, password: &str) -> Target {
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
        assert!(!sql.contains("fastgate_join"), "{sql}");
    }
}
