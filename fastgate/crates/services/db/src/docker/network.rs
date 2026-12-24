//! How a server's port reaches this machine: over the machine's own network, which the container
//! shares, or published by Docker, whose forwarder then carries every byte.
//!
//! Only an engine that runs on this machine's own kernel and in its network has the first, so the
//! engine's own words choose. A choice they leave wrong shows at the server's first sign-in.

use super::{docker, failed, stdout};
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// How the port of a server's container reaches this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Network {
    /// The container has this machine's network, and PostgreSQL listens on the port itself.
    Host,
    /// Docker forwards the port to PostgreSQL's own in the container's network.
    Published,
}

/// The Docker engine, as `docker info` shows it.
#[derive(Debug)]
pub(crate) struct Engine {
    /// A digest of its ID, so it can name a file.
    pub id: String,
    pub memory: u64,
    /// `None` when it does not say all of them.
    traits: Option<Traits>,
}

/// What tells an engine on this machine's own network from one behind a wall.
#[derive(Debug, Deserialize)]
struct Traits {
    system: String,
    kernel: String,
    security: Vec<String>,
    /// The registry it pulls from. Podman, which answers Docker's calls too, names none.
    registry: String,
}

const INFO: &str = "{{.ID}} {{.MemTotal}} {\"system\":{{json .OperatingSystem}},\"kernel\":{{json .KernelVersion}},\
                    \"security\":{{json .SecurityOptions}},\"registry\":{{json .IndexServerAddress}}}";

/// What the engine says of itself now.
pub(crate) fn engine() -> fastgate_diag::Result<Engine> {
    let out = docker(&["info", "--format", INFO])?;
    if !out.status.success() {
        return Err(failed("read the Docker engine's memory capacity", &out));
    }
    read_engine(&stdout(&out))
}

fn read_engine(text: &str) -> fastgate_diag::Result<Engine> {
    let state = |cause: &str| Diagnostic::error(&code::BAD_STATE, cause).boxed();
    let mut words = text.splitn(3, ' ');
    let (Some(id), Some(limit)) = (words.next(), words.next()) else {
        return Err(state("the Docker engine supplied no ID and memory limit"));
    };
    let memory = limit
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| state("the Docker engine's memory capacity is unknown"))?;
    if id.is_empty() {
        return Err(state("the Docker engine's identity is unknown"));
    }
    Ok(Engine {
        id: fastgate_base::hex::encode(Sha256::digest(id)),
        memory,
        traits: words
            .next()
            .and_then(|said| serde_json::from_str(said).ok()),
    })
}

/// Whether a container on the engine's host network listens on this machine's own loopback
/// address, as far as Docker tells.
pub(crate) fn shares_loopback(engine: &Engine) -> bool {
    let endpoint = || {
        let out = docker(&[
            "context",
            "inspect",
            "--format",
            "{{.Endpoints.docker.Host}}",
        ]);
        out.ok().filter(|out| out.status.success())
    };
    on_this_machine(engine) && endpoint().is_some_and(|out| local(&stdout(&out)))
}

/// Whether the engine is Docker's own and runs in this machine's network. Rootless Docker and
/// Docker Desktop keep their containers in a network of their own, and WSL's is Windows' to give.
fn on_this_machine(engine: &Engine) -> bool {
    engine.traits.as_ref().is_some_and(|said| {
        let rootless = said
            .security
            .iter()
            .any(|option| option.split(',').any(|word| word == "name=rootless"));
        !rootless
            && !said.system.contains("Docker Desktop")
            && !said.kernel.to_ascii_lowercase().contains("microsoft")
            && !said.registry.is_empty()
    })
}

/// Whether the engine's address, which `DOCKER_HOST` or the chosen context gives, is a socket of
/// this machine.
fn local(endpoint: &str) -> bool {
    endpoint.starts_with("unix://")
}

/// Whether PostgreSQL takes connections on the loopback address, as the container `id` itself
/// sees it. `false` also where the image has no `pg_isready` to ask with.
pub(crate) fn answers_inside(id: &str) -> fastgate_diag::Result<bool> {
    let asked = docker(&["exec", id, "pg_isready", "-q", "-h", "127.0.0.1"])?;
    Ok(asked.status.success())
}

/// The names of the programs that run in the container `id`.
pub(crate) fn programs(id: &str) -> fastgate_diag::Result<BTreeSet<String>> {
    let out = docker(&["top", id, "-eo", "pid,comm"])?;
    if !out.status.success() {
        return Err(failed("list the programs of the test server", &out));
    }
    Ok(named_programs(&stdout(&out)))
}

/// The programs in `docker top`'s table: a line of headings, then a process on each.
fn named_programs(table: &str) -> BTreeSet<String> {
    let processes = table.lines().skip(1);
    processes
        .filter_map(|line| Some(line.trim().split_once(char::is_whitespace)?.1.trim().into()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOCKET: &str = "unix:///var/run/docker.sock";

    /// `docker info` as an engine answers it, with `change` made to a Docker Engine's own words.
    fn answer(change: impl FnOnce(&mut serde_json::Value)) -> Engine {
        let mut said = serde_json::json!({
            "system": "Ubuntu 24.04.5 LTS",
            "kernel": "6.8.0-1021-aws",
            "security": ["name=apparmor", "name=seccomp,profile=builtin", "name=cgroupns"],
            "registry": "https://index.docker.io/v1/",
        });
        change(&mut said);
        read_engine(&format!("1b4a746e-e525 132321030144 {said}")).unwrap()
    }

    fn shares(engine: &Engine, endpoint: &str) -> bool {
        on_this_machine(engine) && local(endpoint)
    }

    #[test]
    fn only_dockers_own_engine_on_a_local_socket_shares_this_machines_network() {
        let docker = answer(|_| {});
        assert!(shares(&docker, SOCKET));
        assert_eq!(docker.memory, 132_321_030_144);

        let rootless = answer(|said| said["security"][2] = "name=rootless".into());
        assert!(!shares(&rootless, SOCKET), "rootless Docker");
        let desktop = answer(|said| {
            said["system"] = "Docker Desktop".into();
            said["kernel"] = "6.10.14-linuxkit".into();
        });
        let socket = "unix:///home/u/.docker/desktop/docker.sock";
        assert!(!shares(&desktop, socket), "Docker Desktop");
        for kernel in [
            "5.15.167.4-microsoft-standard-WSL2",
            "4.4.0-19041-Microsoft",
        ] {
            let wsl = answer(|said| said["kernel"] = kernel.into());
            assert!(!shares(&wsl, SOCKET), "WSL: {kernel}");
        }
        for host in ["tcp://127.0.0.1:2375", "ssh://ci@builder", ""] {
            assert!(!shares(&docker, host), "a remote DOCKER_HOST: {host}");
        }
    }

    /// Podman answers Docker's calls with its own words, and names no registry among them.
    #[test]
    fn podmans_docker_never_shares_this_machines_network() {
        let podman = |security: &[&str]| {
            answer(|said| {
                said["system"] = "fedora".into();
                said["security"] = security.into();
                said["registry"] = "".into();
            })
        };
        let socket = "unix:///run/podman/podman.sock";
        assert!(!shares(&podman(&["name=seccomp"]), socket), "as root");
        let rootless = podman(&["name=seccomp", "name=rootless"]);
        assert!(!shares(&rootless, socket), "rootless");
    }

    #[test]
    fn an_engine_that_leaves_a_word_out_publishes_and_still_has_its_memory() {
        for left_out in ["system", "kernel", "security", "registry"] {
            let engine = answer(|said| said[left_out] = serde_json::Value::Null);
            assert!(!shares(&engine, SOCKET), "{left_out}");
            assert_eq!(engine.memory, 132_321_030_144);
        }
        let short = read_engine("1b4a746e-e525 132321030144").unwrap();
        assert!(!shares(&short, SOCKET), "no words at all");
        for broken in ["", "1b4a746e-e525", " 5 {}", "id 0 {}", "id many {}"] {
            assert!(read_engine(broken).is_err(), "{broken:?}");
        }
    }

    #[test]
    fn the_programs_of_a_container_are_named_once_each() {
        let table = "PID                 COMMAND\n4242                postgres\n4243                postgres\n4300                cron job\n";
        let named = named_programs(table);
        assert_eq!(named.iter().collect::<Vec<_>>(), ["cron job", "postgres"]);
    }
}
