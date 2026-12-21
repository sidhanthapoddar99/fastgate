//! Admit the combined memory limits of the broker's Docker shards.
//!
//! A per-engine lock protects startup until Docker records every admitted shard. Docker's own
//! container limits then stand for the reservation, including between database runs.

use super::{HOME_LABEL, IDENTITY_LABEL, docker, failed, stdout};
use crate::lock::{self, Held, Mode};
use fastgate_diag::{Diagnostic, codes::db as code};
use sha2::{Digest, Sha256};

pub(crate) fn total_memory(per_shard: &str, shards: u16) -> fastgate_diag::Result<u64> {
    size(per_shard)
        .and_then(|bytes| bytes.checked_mul(u64::from(shards)))
        .filter(|bytes| *bytes > 0)
        .ok_or_else(|| state("the aggregate Docker memory limit is invalid"))
}

pub(crate) fn reserve_memory(
    per_shard: &str,
    shards: u16,
) -> fastgate_diag::Result<(Held, String)> {
    let requested = total_memory(per_shard, shards)?;
    let (engine, total) = engine_memory()?;
    let directory = lock::admission_dir().map_err(|e| state(format!("database admission: {e}")))?;
    let path = directory.join(format!("docker-{engine}.lock"));
    let held = lock::acquire(&path, Mode::Exclusive)
        .map_err(|e| crate::server::state_error(&path, "locked", &e))?;
    prune_unstarted(&[], UNSTARTED);
    check(total, charged_memory()?, requested)?;
    Ok((held, engine))
}

pub(crate) fn engine_memory() -> fastgate_diag::Result<(String, u64)> {
    let out = docker(&["info", "--format", "{{.ID}} {{.MemTotal}}"])?;
    if !out.status.success() {
        return Err(failed("read the Docker engine's memory capacity", &out));
    }
    let text = stdout(&out);
    let (id, limit) = text
        .split_once(' ')
        .ok_or_else(|| state("the Docker engine supplied no ID and memory limit"))?;
    let total = limit
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| state("the Docker engine's memory capacity is unknown"))?;
    if id.is_empty() {
        return Err(state("the Docker engine's identity is unknown"));
    }
    Ok((fastgate_base::hex::encode(Sha256::digest(id)), total))
}

/// How old a container that never started must be before it counts as a start that was cut off.
/// A start goes from create to start in seconds.
const UNSTARTED: &str = "10m";

/// Every container made before the prune, on every Docker: a cut a second ahead of now. Docker
/// before 29 rounds a duration's cut down to the whole second, so `0s` keeps a container made
/// earlier in the same second.
#[cfg(test)]
const EVERY: &str = "-1s";

/// Removes the broker's containers that are not running and were made more than `older` ago, of
/// any home, with every label of `labels` as well: a start cut off between create and start leaves
/// a container that reserves memory but can never run, and whose home may be gone. Docker removes
/// a container that ran when it stops, so a running server is never touched. Housekeeping only: a
/// prune that fails, as when Docker is running another, leaves them for the next start.
///
/// Docker before 29 rounds the cut of a duration down to the whole second, so a container up to a
/// second older than `older` may stay until the next prune. The cut errs early on every version,
/// so a younger container is never removed.
fn prune_unstarted(labels: &[&str], older: &str) -> bool {
    let mut args = vec![
        "container".to_owned(),
        "prune".into(),
        "--force".into(),
        "--filter".into(),
        format!("label={HOME_LABEL}"),
        "--filter".into(),
        format!("label={IDENTITY_LABEL}"),
        "--filter".into(),
        format!("until={older}"),
    ];
    for label in labels {
        args.extend(["--filter".into(), format!("label={label}")]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    docker(&args).is_ok_and(|out| out.status.success())
}

fn charged_memory() -> fastgate_diag::Result<u64> {
    let home = format!("label={HOME_LABEL}");
    let identity = format!("label={IDENTITY_LABEL}");
    let out = docker(&[
        "ps",
        "--all",
        "--quiet",
        "--no-trunc",
        "--filter",
        &home,
        "--filter",
        &identity,
    ])?;
    if !out.status.success() {
        return Err(failed("list the broker's Docker memory reservations", &out));
    }
    stdout(&out).lines().try_fold(0_u64, |total, id| {
        let used = charge(id)?;
        total
            .checked_add(used)
            .ok_or_else(|| state("the Docker memory reservations overflowed"))
    })
}

fn charge(id: &str) -> fastgate_diag::Result<u64> {
    let out = docker(&[
        "inspect",
        "--type",
        "container",
        "--format",
        "{{.State.Status}} {{.HostConfig.Memory}}",
        id,
    ])?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        if error.contains("No such object") || error.contains("No such container") {
            return Ok(0);
        }
        return Err(failed("read a broker container's memory reservation", &out));
    }
    let text = stdout(&out);
    let (status, limit) = text
        .split_once(' ')
        .ok_or_else(|| state("a Docker memory reservation is unreadable"))?;
    if matches!(status, "exited" | "dead") {
        return Ok(0);
    }
    limit
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| state("a running or pending broker container has no verified memory limit"))
}

fn size(value: &str) -> Option<u64> {
    let len = value.bytes().take_while(u8::is_ascii_digit).count();
    let magnitude = value[..len].parse::<u64>().ok()?;
    let unit = match &value[len..].to_ascii_lowercase()[..] {
        "" | "b" => 1,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        _ => return None,
    };
    magnitude.checked_mul(unit)
}

fn check(total: u64, reserved: u64, requested: u64) -> fastgate_diag::Result<()> {
    let free = total.saturating_sub(reserved);
    if requested > free {
        return Err(Diagnostic::error(
            &code::DOCKER_MEMORY,
            format!(
                "Docker memory in bytes: {reserved} reserved, {free} free, {requested} requested, {total} total"
            ),
        ).boxed());
    }
    Ok(())
}

fn state(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A container of the broker's, with the fixture's label, made from the pinned image; started
    /// when `run`.
    fn container(fixture: &str, run: bool) -> String {
        let mut args = vec!["create", "--rm", "--memory", "64m"];
        let labels = [
            format!("{HOME_LABEL}=cut-off"),
            format!("{IDENTITY_LABEL}=cut-off"),
            fixture.to_owned(),
        ];
        for label in &labels {
            args.extend(["--label", label]);
        }
        args.extend(["postgres:19.0-alpine", "sleep", "300"]);
        let id = stdout(&docker(&args).unwrap());
        if run {
            assert!(docker(&["start", &id]).unwrap().status.success());
        }
        id
    }

    #[test]
    fn a_start_cut_off_before_its_container_ran_is_removed_and_a_running_server_stays() {
        let fixture = crate::test_fixture::Fixture::new().expect("fixture");
        let label = fixture.label();
        let running = container(&label, true);
        // Made last, just before the prune, in the same second on a fast machine.
        let cut_off = container(&label, false);
        // Docker runs one prune at a time for the whole machine and refuses any other, so another
        // process's prune only delays this one.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !prune_unstarted(&[&label], EVERY) {
            assert!(Instant::now() < deadline, "Docker refused every prune");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(super::super::inspect(&cut_off).unwrap().is_none());
        assert!(super::super::inspect(&running).unwrap().is_some());
        assert!(docker(&["rm", "-f", &running]).unwrap().status.success());
    }

    #[test]
    fn a_second_server_cannot_overbook_a_running_servers_memory() {
        let total = 8 << 30;
        let three_shards = size("2g").unwrap() * 3;
        check(total, 0, three_shards).unwrap();
        let refused = check(total, three_shards, size("3g").unwrap()).unwrap_err();
        assert_eq!(refused.code.id, "FG7020");
        assert_eq!(
            refused.cause,
            "Docker memory in bytes: 6442450944 reserved, 2147483648 free, 3221225472 requested, 8589934592 total"
        );
        assert!(!refused.code.explain.contains("53300"));
        check(total, three_shards, size("2gb").unwrap()).unwrap();
        check(total, 0, size("3g").unwrap()).unwrap();
    }
}
