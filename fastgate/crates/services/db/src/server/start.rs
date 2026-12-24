//! Starting a server: its containers, its password, its records and roles, then its record. The
//! caller holds the exclusive lock.

mod host;

use super::{
    RECORD_FORMAT, Record, Shard, Spec, USER, home_tag, management, sql_error, state_error,
    write_private,
};
use crate::docker::Network;
use crate::ident::{self, Identity};
use crate::{docker, wire};
use fastgate_diag::{Diagnostic, codes::db as code};
use host::Tried;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a new server may take to accept a query.
const READY_WAIT: Duration = Duration::from_secs(90);

/// The loopback ports the broker picks from at random.
const PORTS: std::ops::Range<u16> = 41_000..49_000;
/// How many ports a start picks before it counts the range as taken.
const PORT_TRIES: usize = 8;

/// What a new shard needs once it answers.
type SetUp<'a> = dyn Fn(&Shard, &str) -> fastgate_diag::Result<()> + 'a;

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
        let shards = Shards {
            at: (db_dir, &tag, generation),
            spec,
            password: &password,
            funding,
            engine: docker::engine()?,
        };
        shards.start(&mut record, &setup)?;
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

/// The shards of one server, as every try to start them needs them.
struct Shards<'a> {
    /// The home's folder and its tag, and the generation in the containers' names.
    at: (&'a Path, &'a str, &'a str),
    spec: &'a Spec,
    password: &'a str,
    funding: Option<&'a fastgate_queue::Lease>,
    engine: docker::Engine,
}

impl Shards<'_> {
    /// Starts every shard and sets each up once it answers: on the machine's own network where the
    /// project and the engine allow it, or else with a published port. A try on the machine's
    /// network that fails costs one start, so nothing remembers it.
    fn start(&self, record: &mut Record, setup: &SetUp<'_>) -> fastgate_diag::Result<()> {
        if self.spec.may_share_network()
            && docker::shares_loopback(&self.engine)
            && self.start_on_host(record, setup)?
        {
            return Ok(());
        }
        self.create(Network::Published, record)?;
        waits_to_answer();
        let deadline = Instant::now() + READY_WAIT;
        for shard in &record.shards {
            wait_ready(shard, self.password, deadline)?;
            setup(shard, self.password)?;
        }
        Ok(())
    }

    /// Whether every shard runs on the machine's own network now. None of their containers is left
    /// when one does not.
    fn start_on_host(&self, record: &mut Record, setup: &SetUp<'_>) -> fastgate_diag::Result<bool> {
        let mut why = format!("{PORT_TRIES} ports were taken before it listened");
        for _ in 0..PORT_TRIES {
            let tried = self.try_on_host(record, setup)?;
            if tried == Tried::Ready {
                return Ok(true);
            }
            for shard in &record.shards {
                docker::remove(&shard.container_id, self.at.1, &record.identity)?;
            }
            record.shards.clear();
            if let Tried::Unfit(said) = tried {
                why = said;
                break;
            }
        }
        eprintln!(
            "fastgate: warning: the test server does not run on this machine's own network, so \
             Docker forwards its port, which costs each case time: {why}"
        );
        Ok(false)
    }

    fn try_on_host(&self, record: &mut Record, setup: &SetUp<'_>) -> fastgate_diag::Result<Tried> {
        match self.create(Network::Host, record) {
            Ok(()) => {}
            // Docker's own refusal, such as a rule against the host's network.
            Err(e) if [code::DOCKER_FAILED.id, code::NO_PORT.id].contains(&e.code.id) => {
                return Ok(Tried::Unfit(e.cause.clone()));
            }
            Err(e) => return Err(e),
        }
        waits_to_answer();
        let deadline = Instant::now() + READY_WAIT;
        for shard in &record.shards {
            match host::wait_ready(shard, self.password, deadline)? {
                Tried::Ready => setup(shard, self.password)?,
                other => return Ok(other),
            }
        }
        Ok(Tried::Ready)
    }

    /// Creates and starts each shard's container, within Docker's memory.
    fn create(&self, network: Network, record: &mut Record) -> fastgate_diag::Result<()> {
        let (db_dir, tag, generation) = self.at;
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage("admitting Docker memory");
        let _admission = docker::reserve_memory(&self.engine, &self.spec.memory, self.spec.shards)?;
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage("starting the Docker containers");
        for index in 0..self.spec.shards {
            check_running()?;
            let name = format!(
                "{}{tag}-{}-{index}-{generation}",
                ident::CONTAINER_PREFIX,
                record.identity
            );
            let launch = docker::Launch {
                name: &name,
                image_id: &record.image_id,
                home_label: tag,
                identity: &record.identity,
                network,
                port: 0,
                user: USER,
                password: self.password,
                initdb_args: &self.spec.initdb_args,
                settings: &record.settings,
                memory: &self.spec.memory,
                tmpfs: &self.spec.tmpfs,
            };
            let funding = self.funding.map(|lease| (lease, &*self.engine.id));
            let shard = start_shard(db_dir, launch, funding, &record.shards)?;
            record.shards.push(shard);
        }
        Ok(())
    }
}

fn waits_to_answer() {
    #[cfg(feature = "test-fixtures")]
    crate::test_fixture::startup_stage(
        "waiting for PostgreSQL to answer and initializing the broker",
    );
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
    beside: &[Shard],
) -> fastgate_diag::Result<Shard> {
    for _ in 0..PORT_TRIES {
        let port = random_port()?;
        // Docker says at once that a port to publish is taken. On the machine's own network only
        // PostgreSQL finds that out, a second later.
        if launch.network == Network::Host && !host::is_free(port, beside) {
            continue;
        }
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
            "{PORT_TRIES} loopback ports in {}..{} were taken",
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

fn name_taken(name: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::NAME_TAKEN,
        format!("a container fastgate did not make holds the name {name}; it was left alone"),
    )
    .boxed()
}

#[cfg(test)]
mod tests;
