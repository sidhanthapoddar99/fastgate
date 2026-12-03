//! The pathname scope of stamp-free host questions.

use std::path::Path;

/// Names the answerer may verify directly on the proc or sys mount. Aliases and traversal
/// components are excluded because this classifier runs before mount-aware resolution.
pub fn host_pseudo_path(path: &Path) -> bool {
    let Some(names) = parts(path) else {
        return false;
    };
    match names.as_slice() {
        [b"proc", b"filesystems" | b"cpuinfo"] => true,
        [b"proc", b"sys", _, ..] | [b"sys", b"kernel", _, ..] => true,
        [b"sys", b"fs", b"selinux"] => true,
        [
            b"sys",
            b"devices",
            b"system",
            b"cpu",
            b"online" | b"offline" | b"possible" | b"present",
        ] => true,
        [b"sys", b"devices", b"system", b"node", name] => name
            .strip_prefix(b"node")
            .is_some_and(|id| !id.is_empty() && id.iter().all(u8::is_ascii_digit)),
        _ => false,
    }
}

/// A mount root or directory walked through to an allowed host question. This allows only
/// namespace evidence, so observing an ancestor never grants a direct content read of it.
pub fn host_pseudo_ancestor(path: &Path) -> bool {
    let Some(names) = parts(path) else {
        return false;
    };
    matches!(
        names.as_slice(),
        [b"proc"]
            | [b"proc", b"sys", ..]
            | [b"sys"]
            | [b"sys", b"kernel", ..]
            | [b"sys", b"fs"]
            | [b"sys", b"devices"]
            | [b"sys", b"devices", b"system"]
            | [b"sys", b"devices", b"system", b"cpu" | b"node"]
    )
}

fn parts(path: &Path) -> Option<Vec<&[u8]>> {
    if crate::forbidden(path) {
        return None;
    }
    let relative = path.as_os_str().as_encoded_bytes().strip_prefix(b"/")?;
    let names: Vec<_> = relative.split(|&byte| byte == b'/').collect();
    (!names.iter().any(|part| matches!(*part, b"" | b"." | b".."))).then_some(names)
}
