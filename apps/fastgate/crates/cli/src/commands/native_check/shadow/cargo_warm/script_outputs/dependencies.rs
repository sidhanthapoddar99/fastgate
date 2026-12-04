//! Cargo's run fingerprint identifies the compile unit and its metadata-producing predecessors.
//! The fingerprint is a selector. The selected proof and its actual bytes still have to validate.

use fastgate_answer::{GuardedRead, Root};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_FINGERPRINT_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Fingerprint {
    deps: Vec<(u64, String, bool, u64)>,
}

pub(super) fn read(
    target: &Path,
    output: &Path,
    stamped: &BTreeMap<PathBuf, GuardedRead>,
) -> Result<Vec<u64>, &'static str> {
    let root = Root::pin(target).map_err(|_| "could not pin the run fingerprint")?;
    let name = output
        .strip_prefix(target)
        .ok()
        .and_then(Path::parent)
        .ok_or("invalid run fingerprint directory")?
        .join("fingerprint")
        .join(super::RUN_FINGERPRINTS[1]);
    let stamp = stamped.get(&name).ok_or("no pre-launch run fingerprint")?;
    let parsed = root
        .inspect(&name, *stamp.stamp(), false, |file| {
            let mut bytes = Vec::new();
            file.take(MAX_FINGERPRINT_BYTES + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > MAX_FINGERPRINT_BYTES
                || fastgate_tree::Digest::of(&bytes).0 != *stamp.digest()
            {
                return None;
            }
            read_ids(&bytes)
        })
        .map_err(|_| "the run fingerprint changed")?
        .ok_or("unrecognized Cargo build-script dependency fingerprint")?;
    Ok(parsed)
}

fn read_ids(bytes: &[u8]) -> Option<Vec<u64>> {
    let fingerprint: Fingerprint = serde_json::from_slice(bytes).ok()?;
    let mut deps = Vec::new();
    for (_, name, public, value) in fingerprint.deps {
        if name != "build_script_build" || public || deps.contains(&value) {
            return None;
        }
        deps.push(value);
    }
    (!deps.is_empty()).then_some(deps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_fingerprints_keep_the_order_of_all_script_predecessors() {
        let bytes =
            br#"{"deps":[[1,"build_script_build",false,8],[2,"build_script_build",false,4]]}"#;
        assert_eq!(read_ids(bytes), Some(vec![8, 4]));
    }

    #[test]
    fn an_unknown_or_ambiguous_predecessor_refuses() {
        for bytes in [
            r#"{"deps":[[1,"another-target",false,8]]}"#,
            r#"{"deps":[[1,"build_script_build",true,8]]}"#,
            r#"{"deps":[[1,"build_script_build",false,8],[2,"build_script_build",false,8]]}"#,
            r#"{"deps":[]}"#,
        ] {
            assert_eq!(read_ids(bytes.as_bytes()), None);
        }
    }
}
