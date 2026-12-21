//! Finding the broker's containers: one by ID, as `docker inspect` shows it, or every one of a home,
//! as `docker ps` lists it.

use super::{HOME_LABEL, IDENTITY_LABEL, docker, failed, stdout};
use fastgate_diag::{Diagnostic, codes::db as code};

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
    pub home: Option<String>,
    pub identity: Option<String>,
    #[cfg(feature = "test-fixtures")]
    pub(crate) fixture: Option<String>,
    /// The loopback port mapped to the server's 5432, when one is.
    pub port: Option<u16>,
}

/// The container `id`, or `None` when no container has that ID.
pub(crate) fn inspect(id: &str) -> fastgate_diag::Result<Option<Inspected>> {
    let out = docker(&["inspect", "--type", "container", id])?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("No such container") || stderr.contains("No such object") {
            return Ok(None);
        }
        return Err(failed(&format!("inspect {id}"), &out));
    }
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| {
        Diagnostic::error(
            &code::DOCKER_FAILED,
            format!("`docker inspect {id}` printed no JSON: {e}"),
        )
        .boxed()
    })?;
    Ok(doc.get(0).map(inspected))
}

fn inspected(c: &serde_json::Value) -> Inspected {
    let label = |k: &str| c["Config"]["Labels"][k].as_str().map(str::to_owned);
    let port = c["NetworkSettings"]["Ports"]["5432/tcp"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|b| b["HostIp"].as_str() == Some("127.0.0.1"))
        .and_then(|b| b["HostPort"].as_str()?.parse().ok());
    Inspected {
        id: c["Id"].as_str().unwrap_or_default().to_owned(),
        running: c["State"]["Running"].as_bool() == Some(true),
        removing: c["State"]["Status"].as_str() == Some("removing"),
        never_started: c["State"]["Status"].as_str() == Some("created")
            && c["State"]["StartedAt"].as_str() == Some("0001-01-01T00:00:00Z"),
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
