//! Process identity for authenticating the peer of a broker control socket.

use fastgate_base::proc;

/// The broker run's ID for fixture metadata. The queue owns process-tree liveness.
pub const RUN_MARKER: &str = "FASTGATE_DB_RUN";

/// The start time of `pid`, or `None` when it does not run (or is a zombie).
pub fn start_time(pid: u32) -> std::io::Result<Option<String>> {
    let text = match std::fs::read_to_string(proc::stat_path(pid)) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match proc::Stat::parse(&text).map(|s| (s.state(), s.field(22))) {
        Some((Some("Z" | "X"), _)) => Ok(None),
        Some((Some(_), Some(start))) => Ok(Some(start.to_owned())),
        _ => Err(std::io::Error::other(format!(
            "/proc/{pid}/stat has an unknown shape"
        ))),
    }
}
