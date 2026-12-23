//! Copies: one database per case, made from the template and dropped when the case ends.
//!
//! A copy is named `fgc_<run>_<32 random hex>`. A name that is already taken is never dropped,
//! because only the run that made it may drop it: another name is drawn instead. In each copy, every template schema is
//! renamed to a fresh `test_<32 hex>` and every function whose `search_path` names it is re-pinned,
//! in one statement. The template was scanned at build time for schema names written as text.

use crate::ident;
use crate::timing::{CopyTimings, DropTimings, elapsed};
use crate::wire::{Conn, Target, Unended, ident as q, literal};
use fastgate_diag::{Diagnostic, codes::db as code};

mod ownership;
#[cfg(test)]
mod tests;
pub(crate) use ownership::activate;

/// A copy a case can use.
#[derive(Clone, PartialEq, Eq)]
pub struct Copy {
    pub name: String,
    /// The copy's schemas, in the template's order.
    pub schemas: Vec<String>,
    /// The password of the copy's own login role, which has the copy's name.
    pub password: String,
}

impl std::fmt::Debug for Copy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Copy")
            .field("name", &self.name)
            .field("schemas", &self.schemas)
            .finish_non_exhaustive()
    }
}

impl Copy {
    /// `postgresql://<role>:<password>@127.0.0.1:<port>`, signing in as the copy's own role.
    pub fn server_url(&self, port: u16) -> String {
        format!(
            "postgresql://{}:{}@127.0.0.1:{port}",
            self.name, self.password
        )
    }

    /// The sign-in of the copy's own role, to `database`, on the server at `port`.
    pub fn target(&self, port: u16, database: &str) -> Target {
        Target {
            host: "127.0.0.1".into(),
            port,
            user: self.name.clone(),
            password: Some(self.password.clone()),
            database: database.into(),
            timeout: std::time::Duration::from_secs(30),
            until: None,
        }
    }
}

/// Names drawn before a copy gives up: a 128-bit suffix is taken only when someone made the name on
/// purpose, so a second clash is not chance.
pub const DRAWS: usize = 3;

/// The SQLSTATEs of a database or role name that is already taken.
const DUPLICATE_DATABASE: &str = "42P04";
const DUPLICATE_ROLE: &str = "42710";

/// A fresh copy for `run`, not yet made: its name, its schemas' names and its role's password.
pub fn plan(run: &str, schemas: usize) -> fastgate_diag::Result<Copy> {
    plan_with(run, schemas, |_| random(16))
}

pub(crate) fn plan_with(
    run: &str,
    schemas: usize,
    password: impl FnOnce(&str) -> fastgate_diag::Result<String>,
) -> fastgate_diag::Result<Copy> {
    let name = ident::copy_name(run, &random(ident::SUFFIX_LEN / 2)?);
    Ok(Copy {
        password: password(&name)?,
        name,
        schemas: (0..schemas)
            .map(|_| random(16).map(|h| format!("test_{h}")))
            .collect::<fastgate_diag::Result<Vec<_>>>()?,
    })
}

/// What creating a planned copy did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    Made,
    /// The name was taken. Nothing was made and nothing was dropped.
    Taken,
}

#[derive(Default)]
pub(crate) struct Options {
    pub limit: Option<u32>,
    pub createdb: bool,
    pub standby: bool,
    pub defer_rename: bool,
    /// The case of this copy holds its room, which pays for the connections that make the copy.
    pub in_room: Option<Unended>,
}

pub(crate) fn create_with_options(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    template_schemas: &[String],
    planned: &Copy,
    options: Options,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Created> {
    let name = &planned.name;
    match elapsed(&mut timings.role_acl_us, || {
        ownership::create_role(mgmt, planned)
    }) {
        Ok(()) => {}
        Err(crate::wire::PgError::Server { code, .. }) if code == DUPLICATE_ROLE => {
            return Ok(Created::Taken);
        }
        Err(e) => return Err(failed(name, "make its role", &e)),
    }
    let sql = format!(
        "CREATE DATABASE {0} OWNER {0} TEMPLATE {1}{2} ALLOW_CONNECTIONS false",
        q(name),
        q(template),
        crate::roles::connection_limit(options.limit),
    );
    match elapsed(&mut timings.create_us, || mgmt.execute(&sql)) {
        Ok(()) => {}
        Err(crate::wire::PgError::Server { code, .. }) if code == DUPLICATE_DATABASE => {
            crate::roles::drop_copy_role(mgmt, name)
                .map_err(|e| failed(name, "discard its newly created role", &e))?;
            return Ok(Created::Taken);
        }
        Err(e) => return Err(failed(name, "create it from the template", &e)),
    }
    elapsed(&mut timings.role_acl_us, || {
        crate::roles::grant_copy(mgmt, planned, &options, &ownership::marker(planned))
    })
    .map_err(|e| failed(name, "give it its own role", &e))?;
    if options.in_room.is_some() {
        // It leaves the room before the case starts, and nothing asks it any more, so it ends while
        // the schemas get their names.
        mgmt.part();
    }
    if !options.defer_rename {
        elapsed(&mut timings.prepare_schemas_us, || {
            let inside = copy_target(name);
            // The second connection of the room, whose smallest size is two.
            let mut conn = match &options.in_room {
                Some(room) => Conn::connect_in_room(&inside, room),
                None => Conn::connect(&inside),
            }?;
            conn.execute(&rename_sql(template_schemas, &planned.schemas))?;
            if options.createdb {
                conn.execute(&format!(
                    "REASSIGN OWNED BY {} TO {}",
                    q(crate::roles::OWNER),
                    q(name),
                ))?;
            }
            // The copy's limit counts this connection too, so a case that opens all of its own at
            // once would be refused while this one still ends.
            conn.end()
        })
        .map_err(|e| failed(name, "rename its schemas", &e))?;
    }
    if options.standby {
        mgmt.execute(&format!(
            "ALTER DATABASE {} ALLOW_CONNECTIONS false",
            q(name)
        ))
        .map_err(|e| failed(name, "seal it for the pool", &e))?;
    }
    Ok(Created::Made)
}

/// The error when every drawn name was taken.
pub fn all_taken() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COPY_FAILED,
        format!("each of {DRAWS} names drawn for a copy was taken; none was dropped"),
    )
    .boxed()
}

/// Drop the objects with the server's proof for this copy, which no borrower used.
pub fn drop_copy(mgmt: &mut Conn, copy: &Copy) -> fastgate_diag::Result<()> {
    drop_unused(mgmt, copy, None)
}

/// [`drop_copy`] for a copy whose case may still hold its `room`.
pub(crate) fn drop_unused(
    mgmt: &mut Conn,
    copy: &Copy,
    room: Option<&(u32, Unended)>,
) -> fastgate_diag::Result<()> {
    let mut timings = DropTimings::default();
    drop_timed(mgmt, copy, room, (None, &|| false), &mut timings)
}

/// Only a confirmed database gets a hook with its credentials.
pub(crate) fn published(mgmt: &mut Conn, copy: &Copy) -> fastgate_diag::Result<bool> {
    ownership::inspect(mgmt, copy)
        .map(|proof| proof.published)
        .map_err(|e| failed(&copy.name, "check its ownership", &e))
}

/// `inside` reaches the copy's own database as the broker, for a copy a borrower used, which may
/// have left prepared transactions there. `disposable` answers whether the copy's server was made
/// for its run alone; it is asked only when the copy's role owns another database. `room` is how
/// many connections the copy's case may hold, while the case still holds the room for them and for
/// one of the broker's.
pub(crate) fn drop_timed(
    mgmt: &mut Conn,
    copy: &Copy,
    room: Option<&(u32, Unended)>,
    on: (Option<&Target>, &dyn Fn() -> bool),
    timings: &mut DropTimings,
) -> fastgate_diag::Result<()> {
    let name = &copy.name;
    if ident::run_of_copy(name).is_none() {
        return Err(Diagnostic::error(
            &code::DROP_FAILED,
            format!("refused to drop `{name}`: not a copy the broker named"),
        )
        .boxed());
    }
    drop_owned(mgmt, copy, room, on, timings).map_err(|e| {
        Diagnostic::error(
            &code::DROP_FAILED,
            format!("could not drop the copy {name} and its role: {e}"),
        )
        .boxed()
    })
}

/// The prepared transactions a borrower left in the copy's own database, by their names. Only
/// those of this database: a transaction of any other is never touched.
pub(crate) fn prepared(mgmt: &mut Conn, copy: &Copy) -> fastgate_diag::Result<Vec<String>> {
    prepared_in(mgmt, copy).map_err(|e| release_failed(copy, &e))
}

fn prepared_in(mgmt: &mut Conn, copy: &Copy) -> Result<Vec<String>, crate::wire::PgError> {
    let ask = "SELECT gid FROM pg_prepared_xacts WHERE database = ";
    let rows = mgmt.query(&format!("{ask}{}", literal(&copy.name)))?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect())
}

/// Rolls back the prepared transactions `gids` of the copy, whose locks a hook would otherwise wait
/// on for good, once every check of the copy's drop passed. The copy must take connections.
pub(crate) fn release_prepared(
    mgmt: &mut Conn,
    copy: &Copy,
    gids: &[String],
    (inside, disposable): (&Target, &dyn Fn() -> bool),
) -> fastgate_diag::Result<()> {
    let released = proved(mgmt, copy, disposable).and_then(|proof| match proof.published {
        true => roll_back(inside, gids),
        false => Ok(()),
    });
    released.map_err(|e| release_failed(copy, &e))
}

fn release_failed(copy: &Copy, e: &crate::wire::PgError) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::DROP_FAILED,
        format!("could not end what is left in the copy {}: {e}", copy.name),
    )
    .boxed()
}

/// The copy's ownership proof, once its drop may go on: the database carries the broker's marker,
/// and a role that owns another database may keep it only on a server made for one run alone.
fn proved(
    mgmt: &mut Conn,
    copy: &Copy,
    disposable: &dyn Fn() -> bool,
) -> Result<ownership::Ownership, crate::wire::PgError> {
    let proof = ownership::inspect(mgmt, copy)?;
    if proof.present && !proof.published {
        return Err(crate::wire::PgError::Protocol(
            "the database lacks the copy ownership marker".into(),
        ));
    }
    // Another database the role owns may have been handed to it rather than made by its case, so
    // it is never dropped here. On a server made for one run alone it stays, with the role, until
    // the whole server is removed; anywhere else the drop refuses.
    if proof.role_owns_other_databases && !disposable() {
        return Err(crate::wire::PgError::Protocol(
            "the copy role still owns other databases".into(),
        ));
    }
    Ok(proof)
}

fn drop_owned(
    mgmt: &mut Conn,
    copy: &Copy,
    room: Option<&(u32, Unended)>,
    (inside, disposable): (Option<&Target>, &dyn Fn() -> bool),
    timings: &mut DropTimings,
) -> Result<(), crate::wire::PgError> {
    let proof = proved(mgmt, copy, disposable)?;
    let keep_role = proof.role_owns_other_databases;
    if proof.published {
        match room {
            Some((limit, room)) if ownership::close(mgmt, copy, *limit)? => mgmt.leave_place(room),
            _ => mgmt.take_place()?,
        }
        if let Some(inside) = inside {
            roll_back_prepared(mgmt, copy, inside)?;
        }
        elapsed(&mut timings.drop_database_us, || {
            mgmt.execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                q(&copy.name)
            ))
        })?;
    }
    if proof.role && !keep_role {
        elapsed(&mut timings.drop_role_us, || {
            crate::roles::drop_copy_role(mgmt, &copy.name)
        })?;
    }
    Ok(())
}

/// Rolls back the prepared transactions in the copy's own database, which no forced drop ends.
fn roll_back_prepared(
    mgmt: &mut Conn,
    copy: &Copy,
    inside: &Target,
) -> Result<(), crate::wire::PgError> {
    let gids = prepared_in(mgmt, copy)?;
    if gids.is_empty() {
        return Ok(());
    }
    roll_back(inside, &gids)
}

fn roll_back(inside: &Target, gids: &[String]) -> Result<(), crate::wire::PgError> {
    let mut conn = Conn::connect(inside)?;
    for gid in gids {
        conn.execute(&format!("ROLLBACK PREPARED {}", literal(gid)))?;
    }
    // A hook that comes next may need every connection of the copy.
    conn.end()
}

/// One `DO` block: rename each schema, then re-pin each function or procedure whose `search_path`
/// names an old name. The stored setting is a list split on commas outside double quotes; a quoted
/// element is unquoted with `""` as a quote, an unquoted one is folded to lower case, as PostgreSQL
/// reads it, and every element is written back with `quote_ident`.
pub fn rename_sql(from: &[String], to: &[String]) -> String {
    let mut renames = String::new();
    let mut map = Vec::new();
    for (old, new) in from.iter().zip(to) {
        renames.push_str(&format!("ALTER SCHEMA {} RENAME TO {};\n", q(old), q(new)));
        map.push(format!("{}, {}", literal(old), literal(new)));
    }
    format!(
        r#"DO $fastgate$
DECLARE r record; m jsonb := jsonb_build_object({map}); e text; n text; new text[]; changed boolean;
BEGIN
{renames}FOR r IN SELECT p.oid::regprocedure AS f, substr(c, 13) AS v FROM pg_proc p, unnest(p.proconfig) c
  WHERE starts_with(c, 'search_path=') LOOP
  new := ARRAY[]::text[]; changed := false;
  FOR e IN SELECT btrim(x) FROM regexp_split_to_table(r.v, ',(?=(?:[^"]*"[^"]*")*[^"]*$)') AS x LOOP
    CONTINUE WHEN e = '';
    n := CASE WHEN left(e, 1) = '"' THEN replace(substr(e, 2, length(e) - 2), '""', '"') ELSE lower(e) END;
    IF m ? n THEN n := m ->> n; changed := true; END IF;
    new := new || quote_ident(n);
  END LOOP;
  IF changed THEN
    EXECUTE format('ALTER ROUTINE %s SET search_path TO %s', r.f, array_to_string(new, ', '));
  END IF;
END LOOP;
END $fastgate$;"#,
        map = map.join(", "),
    )
}

fn random(bytes: usize) -> fastgate_diag::Result<String> {
    crate::wire::random_hex(bytes)
        .map_err(|e| Diagnostic::error(&code::COPY_FAILED, format!("no random name: {e}")).boxed())
}

fn failed(name: &str, step: &str, e: &crate::wire::PgError) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COPY_FAILED,
        format!("could not make the copy {name}: {step}: {e}"),
    )
    .boxed()
}
