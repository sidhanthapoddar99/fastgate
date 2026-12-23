//! A durable witness for the role and database. The local lease records only intent.

use super::{Copy, failed};
use crate::wire::{Conn, PgError, ident as q, literal};
use fastgate_diag::{Diagnostic, codes::db as code};

/// A role is marked in the transaction that creates it. A database starts owned by that role
/// until the broker takes ownership and marks it in a second transaction.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ownership {
    pub role: bool,
    pub present: bool,
    pub published: bool,
    pub role_owns_other_databases: bool,
    pub standby: bool,
    /// The copy is a case's and uses fewer connections than it may, so the room its case still
    /// holds has one for the broker.
    pub has_room: bool,
}

pub(crate) fn marker(copy: &Copy) -> String {
    let digest = crate::wire::scram::hmac(copy.password.as_bytes(), b"fast-gate copy ownership v1");
    format!("fast-gate copy {}", fastgate_base::hex::encode(digest))
}

pub(crate) fn create_role(conn: &mut Conn, copy: &Copy) -> Result<(), PgError> {
    conn.execute(&format!(
        "CREATE ROLE {role} NOLOGIN NOSUPERUSER NOCREATEROLE NOCREATEDB;
         COMMENT ON ROLE {role} IS {mark};",
        role = q(&copy.name),
        mark = literal(&marker(copy)),
    ))
}

pub(crate) fn inspect(conn: &mut Conn, copy: &Copy) -> Result<Ownership, PgError> {
    let rows = conn.query(&format!(
        "WITH owned_role AS (
           SELECT oid, rolcanlogin FROM pg_roles
             WHERE rolname = {name} AND shobj_description(oid, 'pg_authid') = {mark}
         ), selected_database AS (
           SELECT COALESCE(pg_get_userbyid(datdba) = current_user
                    AND shobj_description(oid, 'pg_database') = {mark}, false) AS marked,
                  datallowconn,
                  datallowconn AND pg_stat_get_db_numbackends(oid) < datconnlimit AS has_room
             FROM pg_database WHERE datname = {name}
         )
         SELECT EXISTS(SELECT FROM owned_role),
                EXISTS(SELECT FROM selected_database),
                EXISTS(SELECT FROM selected_database WHERE marked),
                EXISTS(SELECT FROM pg_database d JOIN owned_role r ON d.datdba = r.oid
                       WHERE d.datname <> {name}),
                EXISTS(SELECT FROM owned_role WHERE NOT rolcanlogin)
                AND EXISTS(SELECT FROM selected_database WHERE marked AND NOT datallowconn),
                EXISTS(SELECT FROM selected_database WHERE marked AND has_room)",
        name = literal(&copy.name),
        mark = literal(&marker(copy)),
    ))?;
    let row = rows
        .first()
        .ok_or_else(|| PgError::Protocol("no copy ownership result".into()))?;
    let flag = |index| row.get(index).and_then(Option::as_deref) == Some("t");
    Ok(Ownership {
        role: flag(0),
        present: flag(1),
        published: flag(2),
        role_owns_other_databases: flag(3),
        standby: flag(4),
        has_room: flag(5),
    })
}

/// A ready copy must prove both its role and its offline database before leaving standby.
pub(crate) fn activate(mgmt: &mut Conn, copy: &Copy) -> fastgate_diag::Result<()> {
    let proof = inspect(mgmt, copy).map_err(|e| failed(&copy.name, "verify the pool copy", &e))?;
    if !proof.role || !proof.published || !proof.standby || proof.role_owns_other_databases {
        return Err(Diagnostic::error(
            &code::COPY_FAILED,
            format!("{} is not an owned, offline pool copy", copy.name),
        )
        .boxed());
    }
    mgmt.execute(&format!(
        "ALTER ROLE {name} LOGIN; ALTER DATABASE {name} ALLOW_CONNECTIONS true",
        name = q(&copy.name),
    ))
    .map_err(|e| failed(&copy.name, "enable its borrower", &e))
}
