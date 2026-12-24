//! Finding the broker's containers: some by their IDs, as `docker inspect` shows them, or every one
//! of a home, as `docker ps` lists it.

use super::{HOME_LABEL, IDENTITY_LABEL, PORT_LABEL, docker, failed, stdout};
use std::collections::BTreeMap;
use std::process::Output;

/// One container the broker made, as `docker ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    pub id: String,
    pub identity: String,
    pub running: bool,
}

/// A container as `docker inspect` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inspected {
    pub id: String,
    pub running: bool,
    /// Docker is removing it, on its own or for someone else, and refuses a second removal.
    pub removing: bool,
    pub never_started: bool,
    /// It ran and stopped, so it holds no memory any more.
    pub ended: bool,
    /// Its memory limit in bytes, when it has one.
    pub memory: Option<u64>,
    pub home: Option<String>,
    pub identity: Option<String>,
    #[cfg(feature = "test-fixtures")]
    pub(crate) fixture: Option<String>,
    /// The loopback port the server answers on: the one Docker maps to its 5432, or its label's on
    /// the machine's own network, where Docker maps none.
    pub port: Option<u16>,
}

/// The container `id`, or `None` when no container has that ID.
pub(crate) fn inspect(id: &str) -> fastgate_diag::Result<Option<Inspected>> {
    Ok(inspect_all([id])?.remove(id))
}

/// The containers of `ids`, by their full ID, in one call. An ID that no container has is left out.
pub(crate) fn inspect_all<'a>(
    ids: impl IntoIterator<Item = &'a str>,
) -> fastgate_diag::Result<BTreeMap<String, Inspected>> {
    let ids: Vec<&str> = ids.into_iter().collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut args = vec!["inspect", "--type", "container"];
    args.extend(&ids);
    answered(&ids, &docker(&args)?)
}

/// Reads what `docker inspect` said of `ids`. It prints the containers it found, names each other
/// one on a line of stderr and fails then. An ID counts as gone only by its own line, so a call
/// that failed for another reason never hides a container.
fn answered(ids: &[&str], out: &Output) -> fastgate_diag::Result<BTreeMap<String, Inspected>> {
    let docs: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let found: BTreeMap<_, _> = docs
        .iter()
        .map(inspected)
        .map(|container| (container.id.clone(), container))
        .collect();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let gone = |id: &str| {
        stderr.lines().any(|line| {
            line.contains(id)
                && (line.contains("No such container") || line.contains("No such object"))
        })
    };
    let mut missing = ids.iter().filter(|id| !found.contains_key(**id)).peekable();
    let explained = out.status.success() == missing.peek().is_none();
    if !explained || !missing.all(|id| gone(id)) {
        return Err(failed(&format!("inspect {}", ids.join(" ")), out));
    }
    Ok(found)
}

fn inspected(c: &serde_json::Value) -> Inspected {
    let label = |k: &str| c["Config"]["Labels"][k].as_str().map(str::to_owned);
    let published = c["NetworkSettings"]["Ports"]["5432/tcp"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|b| b["HostIp"].as_str() == Some("127.0.0.1"))
        .and_then(|b| b["HostPort"].as_str()?.parse().ok());
    let port = match c["HostConfig"]["NetworkMode"].as_str() {
        Some("host") => label(PORT_LABEL).and_then(|port| port.parse().ok()),
        _ => published,
    };
    let status = c["State"]["Status"].as_str();
    Inspected {
        id: c["Id"].as_str().unwrap_or_default().to_owned(),
        running: c["State"]["Running"].as_bool() == Some(true),
        removing: status == Some("removing"),
        never_started: status == Some("created")
            && c["State"]["StartedAt"].as_str() == Some("0001-01-01T00:00:00Z"),
        ended: matches!(status, Some("exited" | "dead")),
        memory: c["HostConfig"]["Memory"].as_u64().filter(|n| *n > 0),
        home: label(HOME_LABEL),
        identity: label(IDENTITY_LABEL),
        #[cfg(feature = "test-fixtures")]
        fixture: label(crate::test_fixture::LABEL),
        port,
    }
}

/// Every container this home's broker made, running or not.
pub(crate) fn list(home_label: &str) -> fastgate_diag::Result<Vec<Found>> {
    list_with_label(HOME_LABEL, home_label)
}

pub(crate) fn list_with_label(label: &str, value: &str) -> fastgate_diag::Result<Vec<Found>> {
    let filter = format!("label={label}={value}");
    let format =
        format!("{{{{.Names}}}}\t{{{{.ID}}}}\t{{{{.Label \"{IDENTITY_LABEL}\"}}}}\t{{{{.State}}}}");
    let out = docker(&[
        "ps",
        "-a",
        "--no-trunc",
        "--filter",
        &filter,
        "--format",
        &format,
    ])?;
    if !out.status.success() {
        return Err(failed("list the broker's containers", &out));
    }
    Ok(stdout(&out)
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\t');
            let (name, id, identity, state) = (f.next()?, f.next()?, f.next()?, f.next()?);
            name.starts_with(crate::ident::CONTAINER_PREFIX)
                .then(|| Found {
                    name: name.to_owned(),
                    id: id.to_owned(),
                    identity: identity.to_owned(),
                    running: state == "running",
                })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    /// Docker's answer: the containers it found, its words on stderr and its exit code.
    fn answer(found: &[&str], stderr: &str, exit: i32) -> Output {
        let docs: Vec<_> = found
            .iter()
            .map(|id| {
                serde_json::json!({"Id": id, "State": {"Status": "running", "Running": true},
                    "HostConfig": {"Memory": 64 << 20}})
            })
            .collect();
        Output {
            status: std::process::ExitStatus::from_raw(exit << 8),
            stdout: serde_json::to_vec(&docs).unwrap(),
            stderr: stderr.into(),
        }
    }

    /// A label alone names no port: Docker's own map does, but for a container on the machine's
    /// network, which has none.
    #[test]
    fn a_port_is_dockers_map_or_the_label_of_a_container_on_the_machines_network() {
        let port = |mode: &str, label: Option<&str>, mapped: Option<&str>| {
            let map =
                mapped.map(|port| serde_json::json!([{"HostIp": "127.0.0.1", "HostPort": port}]));
            inspected(&serde_json::json!({
                "HostConfig": {"NetworkMode": mode},
                "Config": {"Labels": {PORT_LABEL: label}},
                "NetworkSettings": {"Ports": {"5432/tcp": map}},
            }))
            .port
        };
        assert_eq!(port("host", Some("41007"), None), Some(41_007));
        assert_eq!(port("host", None, None), None);
        assert_eq!(port("host", Some("port"), None), None);
        assert_eq!(
            port("bridge", None, Some("41008")),
            Some(41_008),
            "an older one"
        );
        assert_eq!(port("bridge", Some("41007"), Some("41008")), Some(41_008));
        assert_eq!(port("bridge", Some("41007"), None), None);
    }

    #[test]
    fn a_missing_container_is_left_out_and_the_others_are_matched_by_their_id() {
        let [a, b, c] = &["a", "b", "c"].map(|digit| digit.repeat(64));
        for words in [
            "Error response from daemon: No such container",
            "Error: No such object",
        ] {
            let out = answer(&[a, c], &format!("{words}: {b}\n"), 1);
            let found = answered(&[b, c, a], &out).unwrap();
            assert_eq!(found.keys().collect::<Vec<_>>(), [a, c]);
            assert_eq!(&found[c].id, c);
            assert_eq!(found[a].memory, Some(64 << 20));
        }
    }

    #[test]
    fn a_container_that_docker_did_not_answer_for_is_an_error() {
        let [a, b] = &["a", "b"].map(|digit| digit.repeat(64));
        let gone = format!("Error: No such container: {b}\n");
        let late = format!("Error: timeout for {b}\n");
        for (what, out) in [
            ("another failure", answer(&[a], &late, 1)),
            ("one line for two", answer(&[], &gone, 1)),
            ("a failure with every answer", answer(&[a, b], "", 1)),
            ("a success with one answer", answer(&[a], "", 0)),
        ] {
            assert!(answered(&[a, b], &out).is_err(), "{what}");
        }
    }
}
