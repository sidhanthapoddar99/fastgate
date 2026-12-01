//! Copies: one database per case, made from the template and dropped when the case ends.
//!
//! A copy is named `fgc_<run>_<32 random hex>`. A name that is already taken is never dropped,
//! because only the run that made it may drop it: another name is drawn instead. In each copy, every template schema is
//! renamed to a fresh `test_<32 hex>` and every function whose `search_path` names it is re-pinned,
//! in one statement. The template was scanned at build time for schema names written as text.

use crate::ident;
use crate::timing::{CopyTimings, DropTimings, elapsed};
use crate::wire::{Conn, Target, ident as q, literal};
use fast_gate_diag::{Diagnostic, codes::db as code};

mod ownership;

/// A copy a case can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub name: String,
    /// The copy's schemas, in the template's order.
    pub schemas: Vec<String>,
    /// The password of the copy's own login role, which has the copy's name.
    pub password: String,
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
            endpoint: crate::wire::Endpoint::Tcp {
                host: "127.0.0.1".into(),
                port,
            },
            user: self.name.clone(),
            password: Some(self.password.clone()),
            database: database.into(),
            timeout: std::time::Duration::from_secs(30),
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
pub fn plan(run: &str, schemas: usize) -> fast_gate_diag::Result<Copy> {
    plan_with(run, schemas, |_| random(16))
}

pub(crate) fn plan_with(
    run: &str,
    schemas: usize,
    password: impl FnOnce(&str) -> fast_gate_diag::Result<String>,
) -> fast_gate_diag::Result<Copy> {
    let name = ident::copy_name(run, &random(ident::SUFFIX_LEN / 2)?);
    Ok(Copy {
        password: password(&name)?,
        name,
        schemas: (0..schemas)
            .map(|_| random(16).map(|h| format!("test_{h}")))
            .collect::<fast_gate_diag::Result<Vec<_>>>()?,
    })
}

/// What [`create`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    Made,
    /// The name was taken. Nothing was made and nothing was dropped.
    Taken,
}

/// Make the planned copy `planned` of `template`, over the open management connection `mgmt`: the
/// database, its renamed schemas and its own role. `copy_target` gives the superuser's sign-in to a
/// database by name. A failure after the create drops what was made.
pub fn create(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    template_schemas: &[String],
    planned: &Copy,
) -> fast_gate_diag::Result<Created> {
    let result = create_with_options(
        mgmt,
        copy_target,
        template,
        template_schemas,
        planned,
        Options::default(),
        &mut CopyTimings::default(),
    );
    if result.is_err() {
        let _ = drop_copy(mgmt, planned);
    }
    result
}

#[derive(Default)]
pub(crate) struct Options {
    pub limit: Option<u32>,
    pub createdb: bool,
    pub standby: bool,
}

pub(crate) fn create_with_options(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    template_schemas: &[String],
    planned: &Copy,
    options: Options,
    timings: &mut CopyTimings,
) -> fast_gate_diag::Result<Created> {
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
    let made = elapsed(&mut timings.role_acl_us, || {
        crate::roles::grant_copy(mgmt, planned, &options, &ownership::marker(planned))
    })
    .map_err(|e| failed(name, "give it its own role", &e))
    .and_then(|()| {
        elapsed(&mut timings.prepare_schemas_us, || {
            let mut conn = Conn::connect(&copy_target(name))?;
            conn.execute(&rename_sql(template_schemas, &planned.schemas))?;
            if options.createdb {
                conn.execute(&format!(
                    "REASSIGN OWNED BY {} TO {}",
                    q(crate::roles::OWNER),
                    q(name),
                ))?;
            }
            Ok(())
        })
        .map_err(|e| failed(name, "rename its schemas", &e))
    });
    made?;
    if options.standby {
        mgmt.execute(&format!(
            "ALTER DATABASE {} ALLOW_CONNECTIONS false",
            q(name)
        ))
        .map_err(|e| failed(name, "seal it for the pool", &e))?;
    }
    Ok(Created::Made)
}

/// A ready copy must prove both its role and its offline database before leaving standby.
pub(crate) fn activate(mgmt: &mut Conn, copy: &Copy) -> fast_gate_diag::Result<()> {
    let proof = ownership::inspect(mgmt, copy)
        .map_err(|e| failed(&copy.name, "verify the pool copy", &e))?;
    if !proof.role || !proof.published || !proof.standby || proof.role_owns_other_databases {
        return Err(Box::new(Diagnostic::error(
            &code::COPY_FAILED,
            format!("{} is not an owned, offline pool copy", copy.name),
        )));
    }
    mgmt.execute(&format!(
        "ALTER ROLE {name} LOGIN; ALTER DATABASE {name} ALLOW_CONNECTIONS true",
        name = q(&copy.name),
    ))
    .map_err(|e| failed(&copy.name, "enable its borrower", &e))
}

/// Plan and create a copy for `run`, drawing a new plan when a name is taken. Nothing records it:
/// a run's cases go through the lifecycle, which writes a lease before each create.
pub fn make(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    run: &str,
    template_schemas: &[String],
) -> fast_gate_diag::Result<Copy> {
    for _ in 0..DRAWS {
        let planned = plan(run, template_schemas.len())?;
        if create(mgmt, copy_target, template, template_schemas, &planned)? == Created::Made {
            return Ok(planned);
        }
    }
    Err(all_taken())
}

/// The error when every drawn name was taken.
pub fn all_taken() -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COPY_FAILED,
        format!("each of {DRAWS} names drawn for a copy was taken; none was dropped"),
    ))
}

/// Drop the objects with the server's proof for this copy.
pub fn drop_copy(mgmt: &mut Conn, copy: &Copy) -> fast_gate_diag::Result<()> {
    drop_timed(mgmt, copy, &mut DropTimings::default())
}

/// Only a confirmed database gets a hook with its credentials.
pub(crate) fn published(mgmt: &mut Conn, copy: &Copy) -> fast_gate_diag::Result<bool> {
    ownership::inspect(mgmt, copy)
        .map(|proof| proof.published)
        .map_err(|e| failed(&copy.name, "check its ownership", &e))
}

pub(crate) fn drop_timed(
    mgmt: &mut Conn,
    copy: &Copy,
    timings: &mut DropTimings,
) -> fast_gate_diag::Result<()> {
    let name = &copy.name;
    if ident::run_of_copy(name).is_none() {
        return Err(Box::new(Diagnostic::error(
            &code::DROP_FAILED,
            format!("refused to drop `{name}`: not a copy the broker named"),
        )));
    }
    drop_owned(mgmt, copy, timings).map_err(|e| {
        Box::new(Diagnostic::error(
            &code::DROP_FAILED,
            format!("could not drop the copy {name} and its role: {e}"),
        ))
    })
}

fn drop_owned(
    mgmt: &mut Conn,
    copy: &Copy,
    timings: &mut DropTimings,
) -> Result<(), crate::wire::PgError> {
    let proof = ownership::inspect(mgmt, copy)?;
    if proof.role_owns_other_databases {
        return Err(crate::wire::PgError::Protocol(
            "the copy role still owns other databases".into(),
        ));
    }
    if proof.present && !proof.published {
        return Err(crate::wire::PgError::Protocol(
            "the database lacks the copy ownership marker".into(),
        ));
    }
    if proof.published {
        elapsed(&mut timings.drop_database_us, || {
            mgmt.execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                q(&copy.name)
            ))
        })?;
    }
    if proof.role {
        elapsed(&mut timings.drop_role_us, || {
            crate::roles::drop_copy_role(mgmt, &copy.name)
        })?;
    }
    Ok(())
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

fn random(bytes: usize) -> fast_gate_diag::Result<String> {
    crate::wire::random_hex(bytes).map_err(|e| {
        Box::new(Diagnostic::error(
            &code::COPY_FAILED,
            format!("no random name: {e}"),
        ))
    })
}

fn failed(name: &str, step: &str, e: &crate::wire::PgError) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COPY_FAILED,
        format!("could not make the copy {name}: {step}: {e}"),
    ))
}
