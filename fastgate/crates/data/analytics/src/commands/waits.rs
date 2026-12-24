//! What held a run in the queue, in words.

/// What a run waited for, to say after a time: `18s for memory`. `kind` is the queue's own word.
/// `None`: the word says nothing to a person, or a newer queue made it.
pub fn for_what(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "memory" | "floor" | "cgroup" | "share-memory" | "pressure" => "for memory",
        "threads" | "share-threads" | "narrow" => "for threads",
        "lock" => "for a lock",
        "slot" => "for a slot",
        "builds" => "for a build",
        "runs-alone" => "to run alone",
        "behind-lock" | "behind-starved" | "behind-alone" => "in line",
        _ if kind.starts_with("disk") => "for disk",
        _ => return None,
    })
}
