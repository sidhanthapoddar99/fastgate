//! The Docker calls: the image's content ID, and starting, finding and removing the broker's own
//! containers. Every call shells out to `docker`, so the broker sees what a person sees.
//!
//! The broker removes a container only by the ID it got when it created it, and only after its labels
//! name this home and its server, so it never stops or removes a container someone else started,
//! even one that took a name the broker uses.

mod find;
mod memory;

#[cfg(feature = "test-fixtures")]
pub(crate) use find::list_with_label;
pub(crate) use find::{Found, inspect, list};
pub(crate) use memory::{engine_memory, reserve_memory, total_memory};

use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The label that names the home a container belongs to.
pub(crate) const HOME_LABEL: &str = "fastgate.db.home";
/// The label that holds the server identity.
pub(crate) const IDENTITY_LABEL: &str = "fastgate.db.identity";

/// How the container of one shard is started.
#[derive(Clone, Copy)]
pub(crate) struct Launch<'a> {
    pub name: &'a str,
    pub image_id: &'a str,
    pub home_label: &'a str,
    pub identity: &'a str,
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
        "--tmpfs",
        &format!("{DATA_MOUNT}:rw,size={}", l.tmpfs),
        "--shm-size",
        "256m",
        "--memory",
        l.memory,
        "--memory-swap",
        l.memory,
        "-p",
        &format!("127.0.0.1:{}:5432", l.port),
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    if let Some(label) = fixture_label {
        args.extend(["--label".into(), label.into()]);
    }
    for e in env_args(l) {
        args.extend(["-e".to_owned(), e]);
    }
    args.push(l.image_id.to_owned());
    for s in l.settings {
        args.push("-c".into());
        args.push(s.clone());
    }
    args
}

/// The image's variables. The password is passed by name, so it never shows in the process list.
fn env_args(l: &Launch<'_>) -> [String; 5] {
    [
        format!("PGDATA={PGDATA}"),
        format!("POSTGRES_USER={}", l.user),
        "POSTGRES_PASSWORD".to_owned(),
        format!("POSTGRES_DB={}", crate::ident::MANAGEMENT_DB),
        format!("POSTGRES_INITDB_ARGS={}", l.initdb_args.join(" ")),
    ]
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
/// container that is already gone has stopped.
pub(crate) fn wait_stopped(id: &str, time: std::time::Duration) {
    let mut command = Command::new("docker");
    command.args(["wait", id]);
    let _ = bounded(command, 4096, time);
}

/// Remove the container `id`, only when its labels name this home and `identity`, and prove it is
/// gone. A container that is already gone is not an error.
pub(crate) fn remove(id: &str, home_label: &str, identity: &str) -> fastgate_diag::Result<()> {
    let Some(found) = inspect(id)? else {
        return Ok(());
    };
    if found.home.as_deref() != Some(home_label) || found.identity.as_deref() != Some(identity) {
        return Err(Diagnostic::error(
            &code::DOCKER_FAILED,
            format!(
                "refused to remove container {id}: its labels do not name this home and server {identity}"
            ),
        ).boxed());
    }
    remove_owned(id)
}

#[cfg(feature = "test-fixtures")]
pub(crate) fn remove_fixture(id: &str, token: &str) -> fastgate_diag::Result<()> {
    let Some(found) = inspect(id)? else {
        return Ok(());
    };
    if found.fixture.as_deref() != Some(token) {
        return Err(Diagnostic::error(
            &code::DOCKER_FAILED,
            format!("refused to remove container {id}: its fixture label does not match"),
        )
        .boxed());
    }
    remove_owned(id)
}

fn remove_owned(id: &str) -> fastgate_diag::Result<()> {
    let out = docker(&["rm", "-f", "-v", id])?;
    if inspect(id)?.is_some() {
        return Err(failed(&format!("remove {id}"), &out));
    }
    Ok(())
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

    #[test]
    fn no_docker_argument_holds_the_password() {
        let settings = vec!["fsync=off".to_owned()];
        let l = Launch {
            name: "fastgate-pg-x-y-0",
            image_id: "sha256:aa",
            home_label: "x",
            identity: "y",
            port: 41_000,
            user: "fastgate",
            password: "s3cret-password",
            initdb_args: &[],
            settings: &settings,
            memory: "1g",
            tmpfs: "1g",
        };
        let args = create_args(&l, None);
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
