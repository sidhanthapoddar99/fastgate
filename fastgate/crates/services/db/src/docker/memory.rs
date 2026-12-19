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
