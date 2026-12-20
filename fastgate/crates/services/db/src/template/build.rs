//! Building a template: create its schemas, run the project's build command once per schema, and
//! seal the result.

use super::failed;
use crate::server::{Server, sql_error};
use crate::spec::{Database, Urls};
use crate::wire::{Conn, ident as q, literal};
use std::time::{Duration, Instant};

/// Create each schema and run the build command for it, with a cleared environment: the variables
/// in `BUILD_PASSES` and `BUILD_KEYED`, then `build-env`.
pub(super) fn migrate(
    server: &Server,
    shard: usize,
    db: &Database,
    (build, name): (&str, &str),
    until: Option<Instant>,
) -> fastgate_diag::Result<()> {
    create_schemas(server, shard, db, build)?;
    let log = server.dir.join("templates").join(format!("{name}.log"));
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| failed(format!("cannot create {}: {e}", parent.display())))?;
    }
    let passes: Vec<&str> = super::BUILD_PASSES
        .iter()
        .chain(super::BUILD_KEYED)
        .copied()
        .collect();
    let port = server.record.shards[shard].port;
    let builder = crate::server::admin::take(port, crate::server::admin::Traffic::Builder, until);
    let _builder = builder.map_err(|e| {
        let e = crate::wire::PgError::of_wait(e);
        sql_error("reserve the template builder's connection", &e)
    })?;
    for schema in &db.schemas {
        let urls = Urls {
            server: builder_url(server, shard),
            database: build.to_owned(),
            schemas: vec![schema.clone()],
            root: db.project_root.clone(),
            container: Some(server.record.shards[shard].container_id.clone()),
        };
        build_schema(server, db, (&urls, &log), &passes, until)?;
    }
    hand_over(server, shard, build)
}

/// Hand what the build made to the owner role, before the trial copy and the seal read it.
fn hand_over(server: &Server, shard: usize, build: &str) -> fastgate_diag::Result<()> {
    Conn::connect(&server.target(shard, build))
        .and_then(|mut conn| conn.execute(&crate::roles::hand_over_sql()))
        .map_err(|e| sql_error("hand what the build made to the owner role", &e))
}

/// Run the build command for the one schema of `urls`, with only the variables in `passes`.
fn build_schema(
    server: &Server,
    db: &Database,
    (urls, log): (&Urls, &std::path::Path),
    passes: &[&str],
    until: Option<Instant>,
) -> fastgate_diag::Result<()> {
    let run = crate::hook::Run {
        argv: &db.build,
        cwd: &db.project_root,
        env: &db.build_env,
        urls,
        extra: &[],
        log,
        base: crate::hook::Base::Only(passes),
        secrets: &[&server.password],
        until,
    };
    crate::hook::run(&run).map_err(|notes| {
        notes.into_iter().fold(
            failed(format!(
                "`{}` failed for schema {}",
                db.build.join(" "),
                urls.schemas.join(" ")
            )),
            |d, n| d.note(n).boxed(),
        )
    })
}

/// The template's schemas, owned by the role a case's own role belongs to.
fn create_schemas(
    server: &Server,
    shard: usize,
    db: &Database,
    build: &str,
) -> fastgate_diag::Result<()> {
    let mut conn = Conn::connect(&server.target(shard, build))
        .map_err(|e| sql_error("reach the build database", &e))?;
    let create: Vec<String> = db
        .schemas
        .iter()
        .map(|s| {
            format!(
                "CREATE SCHEMA {} AUTHORIZATION {};",
                q(s),
                q(crate::roles::OWNER)
            )
        })
        .collect();
    conn.execute(&create.join("\n"))
        .map_err(|e| sql_error("create the template's schemas", &e))
}

/// `postgresql://user:password@127.0.0.1:port` of a shard, signing in as the broker.
pub fn server_url(server: &Server, shard: usize) -> String {
    url_as(crate::server::USER, server, shard)
}

/// The same, signing in as the template's builder.
fn builder_url(server: &Server, shard: usize) -> String {
    url_as(crate::roles::BUILDER, server, shard)
}

fn url_as(user: &str, server: &Server, shard: usize) -> String {
    let s = &server.record.shards[shard];
    format!(
        "postgresql://{user}:{}@127.0.0.1:{}",
        server.password, s.port
    )
}

/// Close and mark the broker-owned build, then publish it with a rename. PostgreSQL's template flag
/// would let any CREATEDB role clone it. Sessions still in the database make rename retry.
pub(super) fn seal(
    mgmt: &mut Conn,
    build: &str,
    name: &str,
    password: &str,
) -> fastgate_diag::Result<()> {
    mgmt.execute(&format!(
        "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false IS_TEMPLATE false",
        q(build),
    ))
    .map_err(|e| sql_error("close the build and mark it a template", &e))?;
    super::ownership::mark(mgmt, build, password, true)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ended = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = {}",
            literal(build)
        );
        let renamed = mgmt.execute(&ended).and_then(|()| {
            mgmt.execute(&format!(
                "ALTER DATABASE {} RENAME TO {}",
                q(build),
                q(name)
            ))
        });
        match renamed {
            Ok(()) => return Ok(()),
            Err(e) if Instant::now() > deadline => {
                return Err(sql_error("publish the template", &e));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
