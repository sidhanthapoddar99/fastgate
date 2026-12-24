//! The template's text check. A trial copy of the build gets its schemas renamed exactly as a case's
//! copy does, and is then searched for the old names. PostgreSQL keeps a reference to an object by
//! its OID and prints it with the new name, so an old name found after the rename is text that a
//! case's copy would keep: a literal in a view, a default, a check, a policy, an index or trigger
//! expression, a routine body or setting, a comment, or a row. Any one refuses the template, because
//! a case on a copy would then reach a schema that does not exist.

use super::failed;
use crate::server::{Server, sql_error};
use crate::spec::Database;
use crate::wire::{Conn, ident as q, literal};
use fastgate_diag::{Diagnostic, codes::db as code};

/// How many findings an error lists.
const SHOWN: usize = 20;

/// Make a trial copy of `build`, rename and search it, and drop it.
pub(super) fn scan(
    server: &Server,
    shard: usize,
    mgmt: &mut Conn,
    db: &Database,
    build: &str,
    name: &str,
) -> fastgate_diag::Result<()> {
    let trial = super::build_name(name, "_trial")?;
    // A process the build command left behind would block the copy.
    mgmt.execute(&format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = {}",
        literal(build)
    ))
    .and_then(|()| {
        mgmt.execute(&format!(
            "CREATE DATABASE {} {} ALLOW_CONNECTIONS false",
            q(&trial),
            crate::ident::copy_of(build)
        ))
    })
    .map_err(|e| sql_error("make a trial copy of the template", &e))?;
    super::ownership::mark(mgmt, &trial, &server.password, false)?;
    {
        let trial = q(&trial);
        mgmt.execute(&format!(
            "REVOKE ALL ON DATABASE {trial} FROM PUBLIC;
             ALTER DATABASE {trial} ALLOW_CONNECTIONS true;"
        ))
    }
    .map_err(|e| sql_error("restrict the trial copy", &e))?;
    let found = search(server, shard, db, build, &trial);
    super::drop_database(mgmt, &trial, &server.password)?;
    let found = found?;
    if found.is_empty() {
        return Ok(());
    }
    let d = Diagnostic::error(
        &code::TEMPLATE_FAILED,
        format!(
            "the template names its schema as text in {} place(s), so a copy's renamed schema would not match",
            found.len()
        ),
    )
    .next("fastgate explain FG7007");
    Err(found
        .into_iter()
        .take(SHOWN)
        .fold(d, Diagnostic::note)
        .boxed())
}

fn search(
    server: &Server,
    shard: usize,
    db: &Database,
    build: &str,
    trial: &str,
) -> fastgate_diag::Result<Vec<String>> {
    let fresh = db
        .schemas
        .iter()
        .map(|_| {
            crate::wire::random_hex(16)
                .map(|h| format!("test_{h}"))
                .map_err(|e| failed(format!("no random name: {e}")))
        })
        .collect::<fastgate_diag::Result<Vec<_>>>()?;
    let mut conn = Conn::connect(&server.target(shard, trial))
        .map_err(|e| sql_error("reach the trial copy", &e))?;
    conn.execute(&crate::copy::rename_sql(&db.schemas, &fresh))
        .map_err(|e| {
            failed(format!(
                "the template's schemas could not be renamed as a copy renames them: {e}"
            ))
        })?;
    let mut found = Vec::new();
    for old in &db.schemas {
        let rows = conn
            .query(&scan_sql(old, build))
            .map_err(|e| sql_error("scan the template", &e))?;
        found.extend(
            rows.into_iter()
                .filter_map(|r| r[0].clone())
                .map(|o| format!("{o} names schema {old} as text")),
        );
        found.extend(rows_naming(&mut conn, &fresh, old)?);
    }
    Ok(found)
}

/// A case-insensitive pattern for `schema` as a whole identifier, so `app` does not match `apply`.
/// Schema names are lowercase letters, digits and `_`, so the name needs no escaping.
fn pattern(schema: &str) -> String {
    literal(&format!("(^|[^a-z0-9_$]){schema}([^a-z0-9_$]|$)"))
}

/// Every object of the renamed trial copy whose text still holds `schema`. Settings are read for
/// the build database and for the role that signs in, never for the rest of the server.
pub fn scan_sql(schema: &str, build: &str) -> String {
    let p = pattern(schema);
    let b = literal(build);
    format!(
        "WITH ns AS (SELECT oid FROM pg_namespace WHERE nspname NOT IN ('pg_catalog', 'information_schema') AND nspname NOT LIKE 'pg\\_toast%'),
         rel AS (SELECT c.oid, c.relkind FROM pg_class c WHERE c.relnamespace IN (SELECT oid FROM ns))
         SELECT 'routine ' || p.oid::regprocedure::text || ' (body)' FROM pg_proc p
           WHERE p.pronamespace IN (SELECT oid FROM ns) AND p.prosqlbody IS NULL AND p.prosrc ~* {p}
         UNION ALL SELECT 'routine ' || p.oid::regprocedure::text || ' (BEGIN ATOMIC body)' FROM pg_proc p
           WHERE p.pronamespace IN (SELECT oid FROM ns) AND p.prosqlbody IS NOT NULL AND pg_get_function_sqlbody(p.oid) ~* {p}
         UNION ALL SELECT 'routine ' || p.oid::regprocedure::text || ' (setting ' || c || ')' FROM pg_proc p, unnest(p.proconfig) c
           WHERE p.pronamespace IN (SELECT oid FROM ns) AND c ~* {p}
         UNION ALL SELECT 'view ' || r.oid::regclass::text FROM rel r WHERE r.relkind IN ('v', 'm') AND pg_get_viewdef(r.oid) ~* {p}
         UNION ALL SELECT 'rule ' || w.rulename || ' on ' || w.ev_class::regclass::text FROM pg_rewrite w
           WHERE w.ev_class IN (SELECT oid FROM rel) AND w.rulename <> '_RETURN' AND pg_get_ruledef(w.oid) ~* {p}
         UNION ALL SELECT 'default or generated column ' || d.adrelid::regclass::text || '.' || a.attname FROM pg_attrdef d
           JOIN pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum
           WHERE d.adrelid IN (SELECT oid FROM rel) AND pg_get_expr(d.adbin, d.adrelid) ~* {p}
         UNION ALL SELECT 'constraint ' || c.conname FROM pg_constraint c
           WHERE c.connamespace IN (SELECT oid FROM ns) AND c.contype IN ('c', 'x') AND pg_get_constraintdef(c.oid) ~* {p}
         UNION ALL SELECT 'index ' || i.indexrelid::regclass::text FROM pg_index i
           WHERE i.indrelid IN (SELECT oid FROM rel) AND (i.indexprs IS NOT NULL OR i.indpred IS NOT NULL) AND pg_get_indexdef(i.indexrelid) ~* {p}
         UNION ALL SELECT 'trigger ' || t.tgname || ' on ' || t.tgrelid::regclass::text FROM pg_trigger t
           WHERE t.tgrelid IN (SELECT oid FROM rel) AND NOT t.tgisinternal
             AND (pg_get_triggerdef(t.oid) ~* {p} OR encode(t.tgargs, 'escape') ~* {p})
         UNION ALL SELECT 'policy ' || o.polname || ' on ' || o.polrelid::regclass::text FROM pg_policy o
           WHERE o.polrelid IN (SELECT oid FROM rel)
             AND (coalesce(pg_get_expr(o.polqual, o.polrelid), '') ~* {p} OR coalesce(pg_get_expr(o.polwithcheck, o.polrelid), '') ~* {p})
         UNION ALL SELECT 'comment on ' || pg_describe_object(classoid, objoid, objsubid) FROM pg_description WHERE description ~* {p}
         UNION ALL SELECT 'database or role setting' FROM pg_db_role_setting s
           WHERE s.setdatabase IN (0, (SELECT oid FROM pg_database WHERE datname = {b}))
             AND s.setrole IN (0, (SELECT oid FROM pg_roles WHERE rolname = current_user))
             AND array_to_string(s.setconfig, ',') ~* {p}"
    )
}

/// The tables in the renamed schemas `fresh` with a row whose text holds `schema`.
fn rows_naming(
    conn: &mut Conn,
    fresh: &[String],
    schema: &str,
) -> fastgate_diag::Result<Vec<String>> {
    let names: Vec<String> = fresh.iter().map(|s| literal(s)).collect();
    let tables = conn
        .query(&format!(
            "SELECT format('%I.%I', n.nspname, c.relname) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname IN ({}) AND c.relkind = 'r' ORDER BY 1",
            names.join(", ")
        ))
        .map_err(|e| sql_error("list the template's tables", &e))?;
    let mut found = Vec::new();
    for table in tables.into_iter().filter_map(|r| r[0].clone()) {
        let rows = conn
            .query(&format!(
                "SELECT count(*) FROM {table} AS x WHERE x::text ~* {}",
                pattern(schema)
            ))
            .map_err(|e| sql_error("scan the template's rows", &e))?;
        let n = rows
            .first()
            .and_then(|r| r[0].as_deref())
            .unwrap_or("0")
            .to_owned();
        if n != "0" {
            found.push(format!(
                "{n} row(s) of {table} name schema {schema} as text"
            ));
        }
    }
    Ok(found)
}
