//! Who signs in where. The broker alone signs in as the server's superuser. A template's objects
//! belong to `fastgate_owner`, a role that cannot sign in. Each copy gets a login role of its own,
//! named as the copy, with a random password. That role acts as `fastgate_owner` and may connect
//! only to its own copy.
//!
//! A case therefore cannot open the management database, another case's copy or a template, even
//! with a wrong database name. A non-superuser also cannot use the server's reserved superuser
//! slots, which keep the broker able to sign in.

use crate::ident;
use crate::wire::{Conn, PgError, ident as q, literal};

/// The role that owns every template object, and so every copied one.
pub const OWNER: &str = "fastgate_owner";

/// Session-local settings used by fixtures that load rows, exercise deadlocks or count calls.
/// Include the list in the server identity so every reused server has the same privileges.
pub const CASE_PARAMETERS: &str = "session_replication_role, deadlock_timeout, track_functions";

/// Run once on each new server, in its management database. Parameter grants need PostgreSQL 15
/// or later. They leave the cases' login roles unprivileged for server-wide changes.
pub fn server_setup_sql() -> String {
    let o = q(OWNER);
    format!(
        "DO $fastgate$ BEGIN
           IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = {owner}) THEN
             CREATE ROLE {o} NOLOGIN;
           END IF;
         END $fastgate$;
         GRANT SET ON PARAMETER {CASE_PARAMETERS} TO {o};
         REVOKE CONNECT, TEMPORARY ON DATABASE {m}, postgres, template1 FROM PUBLIC;",
        owner = literal(OWNER),
        m = q(ident::MANAGEMENT_DB),
    )
}

/// Run on a template's build database before its build: only the superuser may connect to it.
/// Every session in it acts as the owner, so what the build makes belongs to the owner.
pub fn build_sql(build: &str) -> String {
    let b = q(build);
    let o = q(OWNER);
    format!(
        "REVOKE ALL ON DATABASE {b} FROM PUBLIC;
         GRANT CREATE, TEMPORARY ON DATABASE {b} TO {o};
         ALTER DATABASE {b} SET role = {owner};
         ALTER DATABASE {b} ALLOW_CONNECTIONS true;",
        owner = literal(OWNER),
    )
}

/// The login role of the copy `name`, acting as the owner, allowed into that copy alone.
pub(crate) fn grant_copy(
    mgmt: &mut Conn,
    copy: &crate::copy::Copy,
    options: &crate::copy::Options,
    marker: &str,
) -> Result<(), PgError> {
    let n = q(&copy.name);
    let (createdb, grants) = if options.createdb {
        // A CREATEDB role must be unable to assign ownership of its databases to a shared role.
        (
            "CREATEDB",
            format!("GRANT SET ON PARAMETER {CASE_PARAMETERS} TO {n};"),
        )
    } else {
        ("NOCREATEDB", format!("GRANT {} TO {n};", q(OWNER)))
    };
    mgmt.execute(&format!(
        "ALTER ROLE {n} {login} NOSUPERUSER {createdb} NOCREATEROLE PASSWORD {pw}{limit};
         {grants}
         ALTER DATABASE {n} OWNER TO CURRENT_USER;
         COMMENT ON DATABASE {n} IS {mark};
         REVOKE ALL ON DATABASE {n} FROM PUBLIC;
         GRANT ALL ON DATABASE {n} TO {n};
         ALTER DATABASE {n} ALLOW_CONNECTIONS true;",
        pw = literal(&copy.password),
        login = if options.standby { "NOLOGIN" } else { "LOGIN" },
        mark = literal(marker),
        limit = connection_limit(options.limit),
    ))
}

pub(crate) fn connection_limit(limit: Option<u32>) -> String {
    limit.map_or_else(String::new, |n| format!(" CONNECTION LIMIT {n}"))
}

/// Drop the login role of the copy `name`, once its database is gone.
pub(crate) fn drop_copy_role(mgmt: &mut Conn, name: &str) -> Result<(), PgError> {
    let sql = format!("DROP ROLE IF EXISTS {}", q(name));
    match mgmt.execute(&sql) {
        Err(PgError::Server { code, .. }) if code == "2BP01" => {
            mgmt.execute(&format!(
                "REVOKE SET ON PARAMETER {CASE_PARAMETERS} FROM {}",
                q(name),
            ))?;
            mgmt.execute(&sql)
        }
        result => result,
    }
}

/// Copy roles whose database is gone, as a crash between the two drops leaves them.
pub fn lost(mgmt: &mut Conn) -> Result<Vec<String>, PgError> {
    let rows = mgmt.query(&format!(
        "SELECT r.rolname FROM pg_roles r WHERE starts_with(r.rolname, {})
           AND NOT EXISTS (SELECT 1 FROM pg_database d WHERE d.datname = r.rolname)
         ORDER BY 1",
        literal(ident::COPY_PREFIX)
    ))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r[0].clone())
        .filter(|n| ident::run_of_copy(n).is_some())
        .collect())
}
