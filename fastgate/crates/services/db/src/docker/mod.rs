//! The Docker calls: the image's content ID, and starting, finding and removing the broker's own
//! containers. Every call shells out to `docker`, so the broker sees what a person sees.
//!
//! The broker removes a container only by the ID it got when it created it, and only after its labels
//! name this home and its server, so it never stops or removes a container someone else started,
//! even one that took a name the broker uses.

mod find;
mod memory;
mod network;
mod remove;

#[cfg(feature = "test-fixtures")]
pub(crate) use find::list_with_label;
pub(crate) use find::{Found, inspect, inspect_all, list};
pub(crate) use memory::{reserve_memory, total_memory};
pub(crate) use network::{Engine, Network, answers_inside, engine, programs, shares_loopback};
#[cfg(feature = "test-fixtures")]
pub(crate) use remove::remove_fixture;
pub(crate) use remove::{ended, remove};

use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The label that names the home a container belongs to.
pub(crate) const HOME_LABEL: &str = "fastgate.db.home";
/// The label that holds the server identity.
pub(crate) const IDENTITY_LABEL: &str = "fastgate.db.identity";
/// The label that holds the port the server answers on at this machine's loopback address. Docker
/// shows no port of a container on the machine's own network, so there it is the only word of it.
pub(crate) const PORT_LABEL: &str = "fastgate.db.port";

/// How the container of one shard is started.
#[derive(Clone, Copy)]
pub(crate) struct Launch<'a> {
    pub name: &'a str,
    pub image_id: &'a str,
    pub home_label: &'a str,
    pub identity: &'a str,
    pub network: Network,
    pub port: u16,
    pub user: &'a str,
    pub password: &'a str,
    pub initdb_args: &'a [String],
    /// Server settings, `name=value`, each passed as `-c name=value`.
    pub settings: &'a [String],
    pub memory: &'a str,
    pub tmpfs: &'a str,
}

fn docker(args: &[&str]) -> fastgate_diag::Result<Output> {
    docker_output(Command::new("docker").args(args))
}

fn docker_output(command: &mut Command) -> fastgate_diag::Result<Output> {
    fastgate_base::launch::output(command.stdin(Stdio::null())).map_err(|e| {
        Diagnostic::error(&code::NO_DOCKER, format!("cannot run `docker`: {e}")).boxed()
    })
}

fn failed(what: &str, out: &Output) -> Box<Diagnostic> {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let daemon_down = stderr.contains("Cannot connect to the Docker daemon")
        || stderr.contains("error during connect");
    let c = if daemon_down {
        &code::NO_DOCKER
    } else {
        &code::DOCKER_FAILED
    };
    let mut d = Diagnostic::error(c, format!("`docker` could not {what} ({})", out.status));
    for line in stderr.lines().filter(|l| !l.trim().is_empty()).take(8) {
        d = d.note(line.trim().to_owned());
    }
    d.boxed()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The content ID (`sha256:…`) of `image`, pulling it when it is not on the machine.
pub(crate) fn image_id(image: &str) -> fastgate_diag::Result<String> {
    if let Ok(id) = local_image_id(image) {
        return Ok(id);
    }
    let pulled = docker(&["pull", "--quiet", image])?;
    if !pulled.status.success() {
        return Err(failed(&format!("pull {image}"), &pulled));
    }
    local_image_id(image)
}

/// The content ID of `image` as it is on the machine now.
pub(crate) fn local_image_id(image: &str) -> fastgate_diag::Result<String> {
    let out = docker(&["image", "inspect", "--format", "{{.Id}}", image])?;
    if !out.status.success() {
        return Err(failed(&format!("inspect {image}"), &out));
    }
    Ok(stdout(&out))
}

/// Where the server keeps its data: a tmpfs of its own, so the size limit holds on every image
/// layout, including images through PostgreSQL 17 that declare a volume at `/var/lib/postgresql/data`.
pub(crate) const DATA_MOUNT: &str = "/var/lib/fastgate";
/// `PGDATA` inside [`DATA_MOUNT`].
pub(crate) const PGDATA: &str = "/var/lib/fastgate/data";

/// Why a container could not be made.
#[derive(Debug)]
pub(crate) enum NotStarted {
    /// Its port was taken; the container this call created is removed, and another port can be tried.
    PortTaken,
    /// Another container holds the name. It is left alone.
    NameTaken,
}

/// Create one shard's container and start it. Returns its ID. The password reaches Docker through
/// the environment of the `docker` command, never through its arguments, which every user of the
/// machine can read. A container this call did not create is never removed.
pub(crate) fn start(
    l: &Launch<'_>,
    db_dir: &Path,
    funding: Option<(&fastgate_queue::Lease, &str)>,
) -> fastgate_diag::Result<Result<String, NotStarted>> {
    #[cfg(feature = "test-fixtures")]
    let fixture = crate::test_fixture::launch(db_dir)?;
    #[cfg(feature = "test-fixtures")]
    let label = fixture.as_ref().map(|permit| permit.label());
    #[cfg(not(feature = "test-fixtures"))]
    let label: Option<String> = {
        let _ = db_dir;
        None
    };
    let out = docker_with_password(&create_args(l, label.as_deref()), l.password)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("is already in use") {
            return Ok(Err(NotStarted::NameTaken));
        }
        return Err(failed(
            &format!("create the test server container {}", l.name),
            &out,
        ));
    }
    start_created(l, stdout(&out), funding)
}

fn start_created(
    l: &Launch<'_>,
    id: String,
    funding: Option<(&fastgate_queue::Lease, &str)>,
) -> fastgate_diag::Result<Result<String, NotStarted>> {
    // A created container consumes no server memory. Do not allow Docker to
    // start it until the surviving starter knows the exact engine and ID.
    let start = || {
        if let Some((lease, engine)) = funding {
            lease.register_service(crate::gc::worker_handle(
                engine,
                l.home_label,
                l.identity,
                &id,
            )?)?;
        }
        docker(&["start", &id])
    };
    let started = start().map_err(|mut error| {
        if let Err(cleanup) = remove(&id, l.home_label, l.identity) {
            error
                .notes
                .push(format!("could not roll back {}: {cleanup}", l.name));
        }
        error
    })?;
    if started.status.success() {
        return Ok(Ok(id));
    }
    let stderr = String::from_utf8_lossy(&started.stderr).into_owned();
    // The container is ours: this call created it and holds its ID.
    remove(&id, l.home_label, l.identity)?;
    if stderr.contains("port is already allocated") || stderr.contains("address already in use") {
        return Ok(Err(NotStarted::PortTaken));
    }
    Err(failed(
        &format!("start the test server container {}", l.name),
        &started,
    ))
}

fn create_args(l: &Launch<'_>, fixture_label: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "create",
        "--rm",
        "--name",
        l.name,
        "--label",
        &format!("{HOME_LABEL}={}", l.home_label),
        "--label",
        &format!("{IDENTITY_LABEL}={}", l.identity),
        "--label",
        &format!("{PORT_LABEL}={}", l.port),
        "--tmpfs",
        &format!("{DATA_MOUNT}:rw,size={}", l.tmpfs),
        "--shm-size",
        "256m",
        "--memory",
        l.memory,
        "--memory-swap",
        l.memory,
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    args.extend(match l.network {
        Network::Host => ["--network".to_owned(), "host".to_owned()],
        Network::Published => ["-p".to_owned(), format!("127.0.0.1:{}:5432", l.port)],
    });
    if let Some(label) = fixture_label {
        args.extend(["--label".into(), label.into()]);
    }
    for e in env_args(l) {
        args.extend(["-e".to_owned(), e]);
    }
    args.push(l.image_id.to_owned());
    // The last word on a setting wins, so on the machine's network neither the project nor a file
    // of the image moves the server from its port or opens it wider.
    let own = match l.network {
        Network::Host => vec![format!("port={}", l.port), LOOPBACK_ONLY.to_owned()],
        Network::Published => Vec::new(),
    };
    for s in l.settings.iter().cloned().chain(own) {
        args.push("-c".into());
        args.push(s);
    }
    args
}

/// Keeps a server on the machine's own network off every address but the loopback one.
const LOOPBACK_ONLY: &str = "listen_addresses=127.0.0.1";
/// Has `initdb` ask every connection over TCP for the password. The official image lets the
/// loopback address in without one, which on the machine's own network is every user of it.
const ASK_FOR_PASSWORD: &str = "--auth-host=scram-sha-256";

/// The image's variables. The password is passed by name, so it never shows in the process list.
/// On the machine's own network `PGPORT` tells every program in the container the server's port.
fn env_args(l: &Launch<'_>) -> Vec<String> {
    let mut initdb_args = l.initdb_args.join(" ");
    let mut env = vec![
        format!("PGDATA={PGDATA}"),
        format!("POSTGRES_USER={}", l.user),
        "POSTGRES_PASSWORD".to_owned(),
        format!("POSTGRES_DB={}", crate::ident::MANAGEMENT_DB),
    ];
    if l.network == Network::Host {
        initdb_args = format!("{initdb_args} {ASK_FOR_PASSWORD}");
        env.push(format!("PGPORT={}", l.port));
    }
    env.push(format!("POSTGRES_INITDB_ARGS={initdb_args}"));
    env
}

fn docker_with_password(args: &[String], password: &str) -> fastgate_diag::Result<Output> {
    docker_output(
        Command::new("docker")
            .args(args)
            .env("POSTGRES_PASSWORD", password),
    )
}

/// Runs `script` with `sh` in the container `id`, detached, with the server's password as
/// `PGPASSWORD`, which reaches Docker through the environment of the `docker` command. `false` when
/// the container has no `sh` or `psql`, so the script could not do its work.
pub(crate) fn exec_detached(id: &str, password: &str, script: &str) -> fastgate_diag::Result<bool> {
    let has = docker(&["exec", id, "sh", "-c", "command -v psql >/dev/null"])?;
    if !has.status.success() {
        return Ok(false);
    }
    let args = ["exec", "-d", "-e", "PGPASSWORD", id, "sh", "-c", script].map(str::to_owned);
    let out = docker_output(
        Command::new("docker")
            .args(&args)
            .env("PGPASSWORD", password),
    )?;
    if !out.status.success() {
        return Err(failed(&format!("start the idle watcher in {id}"), &out));
    }
    Ok(true)
}

/// Waits until the container `id` has stopped, as Docker reports it, for at most `time`. A
/// container that is already gone has stopped. One that has stopped may be there for a moment yet:
/// [`ended`] waits for that too.
pub(crate) fn wait_stopped(id: &str, time: std::time::Duration) {
    let mut command = Command::new("docker");
    command.args(["wait", id]);
    let _ = bounded(command, 4096, time);
}

/// The most a log read keeps of each stream, and the longest it may run.
const LOG_BYTES: u64 = 16 << 20;
const LOG_TIME: std::time::Duration = std::time::Duration::from_secs(30);

/// What the container `id` wrote from `from` to `until`, by Docker's own stamps: the server's log
/// over that time alone. `None` when Docker cannot give it, as with a log driver that keeps
/// nothing, or when it gives more than [`LOG_BYTES`] or takes longer than [`LOG_TIME`].
pub(crate) fn logs(
    id: &str,
    from: std::time::SystemTime,
    until: std::time::SystemTime,
) -> Option<String> {
    let stamp = |t: std::time::SystemTime| {
        let t = t.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(format!("{}.{:09}", t.as_secs(), t.subsec_nanos()))
    };
    let (since, until) = (stamp(from)?, stamp(until)?);
    let mut command = Command::new("docker");
    command.args(["logs", "--since", &since, "--until", &until, id]);
    let (stdout, stderr) = bounded(command, LOG_BYTES, LOG_TIME)?;
    let mut text = String::from_utf8_lossy(&stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&stdout));
    Some(text)
}

/// The output of `command`, each stream up to `bytes`, once it exited with success within `time`.
/// `None` when it failed, wrote more or ran longer; it is stopped then.
fn bounded(
    mut command: Command,
    bytes: u64,
    time: std::time::Duration,
) -> Option<(Vec<u8>, Vec<u8>)> {
    use std::io::Read;
    let deadline = std::time::Instant::now() + time;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = fastgate_base::launch::spawn(&mut command).ok()?;
    let (sent, read) = std::sync::mpsc::channel();
    let streams: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take()?),
        Box::new(child.stderr.take()?),
    ];
    for (index, stream) in streams.into_iter().enumerate() {
        let sent = sent.clone();
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let whole = stream
                .take(bytes + 1)
                .read_to_end(&mut kept)
                .is_ok_and(|n| n as u64 <= bytes);
            let _ = sent.send((index, whole.then_some(kept)));
        });
    }
    drop(sent);
    let mut kept = [None, None];
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match read.recv_timeout(left) {
            Ok((index, Some(stream))) => kept[index] = Some(stream),
            _ => {
                stop(&mut child);
                return None;
            }
        }
    }
    match fastgate_base::launch::wait_until(&mut child, deadline) {
        Ok(Some(status)) if status.success() => {
            let [stdout, stderr] = kept;
            Some((stdout?, stderr?))
        }
        _ => {
            stop(&mut child);
            None
        }
    }
}

/// Whether the Docker daemon answers.
pub(crate) fn available() -> fastgate_diag::Result<()> {
    let out = docker(&["version", "--format", "{{.Server.Version}}"])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(failed("reach the Docker daemon", &out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_read_is_bounded_in_bytes_and_time() {
        let sh = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let second = std::time::Duration::from_secs(1);
        let (out, err) = bounded(sh("echo out; echo err >&2"), 100, 10 * second).unwrap();
        assert_eq!((&out[..], &err[..]), (&b"out\n"[..], &b"err\n"[..]));
        assert!(bounded(sh("head -c 2000 /dev/zero"), 1000, 10 * second).is_none());
        assert!(bounded(sh("head -c 2000 /dev/zero >&2"), 1000, 10 * second).is_none());
        assert!(bounded(sh("exit 3"), 100, 10 * second).is_none());
        let started = std::time::Instant::now();
        assert!(bounded(sh("exec sleep 30"), 100, second / 5).is_none());
        assert!(
            started.elapsed() < 5 * second,
            "a stalled read is stopped at its time"
        );
    }

    fn launch(network: Network, settings: &[String]) -> Launch<'_> {
        Launch {
            name: "fastgate-pg-x-y-0",
            image_id: "sha256:aa",
            home_label: "x",
            identity: "y",
            network,
            port: 41_000,
            user: "fastgate",
            password: "s3cret-password",
            initdb_args: &[],
            settings,
            memory: "1g",
            tmpfs: "1g",
        }
    }

    #[test]
    fn no_docker_argument_holds_the_password() {
        let settings = vec!["fsync=off".to_owned()];
        for network in [Network::Host, Network::Published] {
            let args = create_args(&launch(network, &settings), None);
            assert!(
                args.iter().all(|a| !a.contains("s3cret-password")),
                "{args:?}"
            );
            assert!(args.contains(&"POSTGRES_PASSWORD".to_owned()));
            assert!(args.contains(&format!("PGDATA={PGDATA}")));
            assert!(
                args.iter()
                    .any(|a| a.starts_with(&format!("{DATA_MOUNT}:")))
            );
        }
    }

    /// On the machine's own network the server listens on the loopback address alone, whatever a
    /// setting before says, and asks for the password there. Nothing of the container is mounted
    /// from the machine, so its Unix socket, which asks nobody, stays inside.
    #[test]
    fn a_server_on_the_machines_network_is_open_to_its_password_alone() {
        let settings = ["port=5433", "listen_addresses=*"].map(str::to_owned);
        let host = create_args(&launch(Network::Host, &settings), None);
        let published = create_args(&launch(Network::Published, &settings), None);
        let has = |args: &[String], word: &str| args.iter().any(|a| a.contains(word));
        assert!(host.ends_with(
            &["-c", "port=41000", "-c", "listen_addresses=127.0.0.1"].map(str::to_owned)
        ));
        assert!(has(&host, "--auth-host=scram-sha-256"), "{host:?}");
        assert!(has(&host, "PGPORT=41000") && !has(&host, ":5432"));
        assert!(host.windows(2).any(|two| two == ["--network", "host"]));

        assert_eq!(published.last().unwrap(), "listen_addresses=*");
        assert!(has(&published, "127.0.0.1:41000:5432"), "{published:?}");
        for word in ["--network", "PGPORT", "--auth-host"] {
            assert!(!has(&published, word), "{word}: {published:?}");
        }
        for args in [&host, &published] {
            assert!(args.contains(&format!("{PORT_LABEL}=41000")), "{args:?}");
            let mounts = ["-v", "--volume", "--mount", "--volumes-from"];
            assert!(!args.iter().any(|a| mounts.contains(&&**a)), "{args:?}");
        }
    }
}
