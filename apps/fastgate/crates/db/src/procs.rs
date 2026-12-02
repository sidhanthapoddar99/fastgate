//! Process identity for authenticating the peer of a broker control socket.

/// The broker run's ID for fixture metadata. The queue owns process-tree liveness.
pub const RUN_MARKER: &str = "FASTGATE_DB_RUN";

/// The start time of `pid`, or `None` when it does not run (or is a zombie).
pub fn start_time(pid: u32) -> std::io::Result<Option<String>> {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // The command name may hold spaces and parentheses; the fields after its last `) ` are plain.
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map(|(_, rest)| rest.split_whitespace().collect())
        .unwrap_or_default();
    match (fields.first(), fields.get(19)) {
        (Some(&"Z"), _) | (Some(&"X"), _) => Ok(None),
        (Some(_), Some(start)) => Ok(Some((*start).to_owned())),
        _ => Err(std::io::Error::other(format!(
            "/proc/{pid}/stat has an unknown shape"
        ))),
    }
}
