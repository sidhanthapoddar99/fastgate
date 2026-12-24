//! Starting a server: its containers, its password, its records and roles, then its record. The
//! caller holds the exclusive lock.

use super::{
    RECORD_FORMAT, Record, Shard, Spec, USER, home_tag, management, sql_error, state_error,
    write_private,
};
use crate::ident::{self, Identity};
use crate::{docker, wire};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a new server may take to accept a query.
const READY_WAIT: Duration = Duration::from_secs(90);

/// The loopback ports the broker picks from at random.
const PORTS: std::ops::Range<u16> = 41_000..49_000;

/// Start every shard and write the record. The caller holds the exclusive lock.
pub(super) fn start(
    db_dir: &Path,
    dir: &Path,
    identity: &Identity,
    image_id: &str,
    (spec, idle): (&Spec, Duration),
    funding: Option<&fastgate_queue::Lease>,
) -> fastgate_diag::Result<()> {
    // Each server's containers have names of their own, so a home made again at the same path
    // starts its server beside the one the old home left, which stops itself once idle.
    let generation =
        wire::random_hex(4).map_err(|e| state_error(dir, "given a server generation", &e))?;
    start_with_setup(
        (db_dir, dir),
        (identity, image_id, &generation),
        spec,
        funding,
        |shard, password| {
            let version = set_up(shard, password, idle)?;
            super::keep_version(db_dir, &spec.image, &version);
            Ok(())
        },
    )
}

fn start_with_setup(
    (db_dir, dir): (&Path, &Path),
    (identity, image_id, generation): (&Identity, &str, &str),
    spec: &Spec,
    funding: Option<&fastgate_queue::Lease>,
    setup: impl Fn(&Shard, &str) -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()> {
    let tag = home_tag(db_dir);
    remove_old(db_dir, dir, &tag, identity)?;
    let _ = std::fs::remove_file(dir.join("server.json"));
    let password = wire::random_hex(24).map_err(|e| state_error(dir, "given a password", &e))?;
    write_private(&dir.join("password"), password.as_bytes())?;
    let mut record = Record {
        format: RECORD_FORMAT,
        identity: identity.as_str().to_owned(),
        image: spec.image.clone(),
        image_id: image_id.to_owned(),
        settings: spec.all_settings(),
        shards: Vec::new(),
        dedicated: funding.is_some(),
    };
    let outcome = (|| {
        start_shards(
            (db_dir, &tag, generation),
            spec,
            &password,
            &mut record,
            funding,
        )?;
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage(
            "waiting for PostgreSQL to answer and initializing the broker",
        );
        let deadline = Instant::now() + READY_WAIT;
        for shard in &record.shards {
            wait_ready(shard, &password, deadline)?;
            setup(shard, &password)?;
        }
        crate::owners::watch(&record, &password)?;
        let json = serde_json::to_vec_pretty(&record).expect("a record serialises");
        write_private(&dir.join("server.json"), &json)
    })();
    outcome.map_err(|mut error| {
        roll_back(&record, &tag, &mut error);
        error
    })
}

fn roll_back(record: &Record, tag: &str, error: &mut Diagnostic) {
    // The exclusive server lock still holds. Only this attempt's unpublished IDs are ours.
    for shard in record.shards.iter().rev() {
        if let Err(cleanup) = docker::remove(&shard.container_id, tag, &record.identity) {
            error.notes.push(format!(
                "could not roll back {}: {cleanup}",
                shard.container
            ));
        }
    }
}

fn start_shards(
    (db_dir, tag, generation): (&Path, &str, &str),
    spec: &Spec,
    password: &str,
    record: &mut Record,
    funding: Option<&fastgate_queue::Lease>,
) -> fastgate_diag::Result<()> {
    #[cfg(feature = "test-fixtures")]
    crate::test_fixture::startup_stage("admitting Docker memory");
    let (_admission, engine) = docker::reserve_memory(&spec.memory, spec.shards)?;
    #[cfg(feature = "test-fixtures")]
    crate::test_fixture::startup_stage("starting the Docker containers");
    for index in 0..spec.shards {
        check_running()?;
        let name = format!(
            "{}{tag}-{}-{index}-{generation}",
            ident::CONTAINER_PREFIX,
            record.identity
        );
        let launch = launch(
            &name,
            tag,
            &record.identity,
            &record.image_id,
            spec,
            &record.settings,
            password,
        );
        record.shards.push(start_shard(
            db_dir,
            launch,
            funding.map(|lease| (lease, engine.as_str())),
        )?);
    }
    Ok(())
}

/// This home's containers of this server that Docker no longer runs as recorded, removed by ID
/// before new ones take their names.
fn remove_old(
    db_dir: &Path,
    dir: &Path,
    tag: &str,
    identity: &Identity,
) -> fastgate_diag::Result<()> {
    let (recorded, verified) = match super::found(db_dir, dir, identity.as_str())? {
        super::Found::Gone => (None, false),
        super::Found::Degraded {
            record,
            password,
            available,
        } => {
            let verified = crate::gc::shards_empty(&record, &password, &available)?;
            (Some(record), verified)
        }
        super::Found::Ready(..) => return Err(super::held_degraded(identity)),
    };
    let in_record = |id: &str| {
        recorded
            .as_ref()
            .is_some_and(|record| record.shards.iter().any(|shard| shard.container_id == id))
    };
    let mut old = Vec::new();
    for found in docker::list(tag)? {
        if found.identity != identity.as_str() {
            continue;
        }
        let started = docker::inspect(&found.id)?.is_some_and(|state| !state.never_started);
        if in_record(&found.id) {
            // A recorded shard goes only once proved empty; one that ran and could not be proved
            // may still hold a run's copies.
            if !verified && started {
                return Err(super::held_degraded(identity));
            }
        } else if found.running {
            // Another server of this home, whose record went with an earlier home at this path.
            // Its containers have other names, and it stops itself once no run holds it.
            continue;
        }
        old.push(found);
    }
    for found in old {
        docker::remove(&found.id, tag, identity.as_str())?;
    }
    Ok(())
}

/// The broker's records, the owners' row with the server's first `idle` time, and the roles cases
/// and holders sign in as, on a new shard. Returns what the server says of itself.
fn set_up(shard: &Shard, password: &str, idle: Duration) -> fastgate_diag::Result<String> {
    let mut conn = management(shard.port, password)
        .map_err(|e| sql_error("set up the broker's records", &e))?;
    crate::template::mark_bootstrap(&mut conn, password)?;
    conn.execute(crate::records::SCHEMA)
        .map_err(|e| sql_error("set up the broker's records", &e))?;
    conn.execute(&crate::owners::schema_sql(idle))
        .map_err(|e| sql_error("set up the server's owners", &e))?;
    conn.execute(&crate::owners::holder_sql(password))
        .map_err(|e| sql_error("set up the role runs hold the server with", &e))?;
    conn.execute(&crate::roles::server_setup_sql(password))
        .map_err(|e| {
            sql_error(
                "set up the roles cases sign in as (PostgreSQL 15 or later)",
                &e,
            )
        })?;
    let said = conn
        .query("SELECT version()")
        .map_err(|e| sql_error("ask the server for its version", &e))?;
    Ok(said.concat().into_iter().flatten().collect())
}

fn start_shard(
    db_dir: &Path,
    mut launch: docker::Launch<'_>,
    funding: Option<(&fastgate_queue::Lease, &str)>,
) -> fastgate_diag::Result<Shard> {
    for _ in 0..8 {
        let port = random_port()?;
        launch.port = port;
        match docker::start(&launch, db_dir, funding)? {
            Ok(id) => {
                return Ok(Shard {
                    container: launch.name.to_owned(),
                    container_id: id,
                    port,
                });
            }
            Err(docker::NotStarted::PortTaken) => {}
            Err(docker::NotStarted::NameTaken) => return Err(name_taken(launch.name)),
        }
    }
    Err(Diagnostic::error(
        &code::NO_PORT,
        format!(
            "eight loopback ports in {}..{} were taken",
            PORTS.start, PORTS.end
        ),
    )
    .boxed())
}

/// Wait until the shard answers a query over TCP. The image's first start runs initdb on a socket
/// only and then restarts on TCP, so a TCP answer comes only from the final server.
fn wait_ready(shard: &Shard, password: &str, deadline: Instant) -> fastgate_diag::Result<()> {
    let mut last = String::new();
    while Instant::now() < deadline {
        check_running()?;
        match management(shard.port, password).and_then(|mut c| c.execute("SELECT 1")) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Diagnostic::error(
        &code::SERVER_NOT_READY,
        format!(
            "{} did not answer on 127.0.0.1:{} within {} s",
            shard.container,
            shard.port,
            READY_WAIT.as_secs()
        ),
    )
    .note(format!("last answer: {last}"))
    .boxed())
}

fn check_running() -> fastgate_diag::Result<()> {
    if fastgate_exec::process::owned::stopping() {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::run::INTERRUPTED,
            "database startup interrupted",
        )
        .boxed());
    }
    Ok(())
}

fn random_port() -> fastgate_diag::Result<u16> {
    let hex =
        wire::random_hex(2).map_err(|e| state_error(Path::new("/dev/urandom"), "read", &e))?;
    let n = u16::from_str_radix(&hex, 16).expect("four hex digits");
    Ok(PORTS.start + n % (PORTS.end - PORTS.start))
}

/// The container to start for one shard, on a port still to pick.
fn launch<'a>(
    name: &'a str,
    tag: &'a str,
    identity: &'a str,
    image_id: &'a str,
    spec: &'a Spec,
    settings: &'a [String],
    password: &'a str,
) -> docker::Launch<'a> {
    docker::Launch {
        name,
        image_id,
        home_label: tag,
        identity,
        port: 0,
        user: USER,
        password,
        initdb_args: &spec.initdb_args,
        settings,
        memory: &spec.memory,
        tmpfs: &spec.tmpfs,
    }
}

fn name_taken(name: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::NAME_TAKEN,
        format!("a container fastgate did not make holds the name {name}; it was left alone"),
    )
    .boxed()
}

#[cfg(test)]
mod tests;
