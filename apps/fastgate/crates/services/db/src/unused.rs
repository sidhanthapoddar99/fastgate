//! Templates no run used for a week. Each run marks its template used, as `templates/<name>.used`
//! in the server folder; `gc` drops a template whose mark is older than `KEEP`, only while it holds
//! the server's exclusive lock, so no run can be copying from it.

use crate::ident;
use crate::server::{self, Record, sql_error};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::gc::KEEP;

fn mark(dir: &Path, template: &str) -> PathBuf {
    dir.join("templates").join(format!("{template}.used"))
}

/// Mark `template` used now, in the server folder `dir`.
pub(crate) fn touch(dir: &Path, template: &str) -> fastgate_diag::Result<()> {
    let path = mark(dir, template);
    let folder = path.parent().expect("a mark has a folder");
    std::fs::create_dir_all(folder).map_err(|e| server::state_error(folder, "created", &e))?;
    std::fs::write(&path, b"").map_err(|e| server::state_error(&path, "written", &e))
}

/// Whether `template` is due: its mark is older than `keep`. A template with no mark, such as one
/// built before marks existed, is not due, because how long it went unused is unknown.
fn due(dir: &Path, template: &str, keep: Duration, now: SystemTime) -> bool {
    std::fs::metadata(mark(dir, template))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|age| age >= keep)
}

/// Drop each due template on every shard of the server in `dir`, and return their names. The
/// caller holds the server's exclusive lock.
pub(crate) fn drop_templates(
    dir: &Path,
    record: &Record,
    password: &str,
    now: SystemTime,
) -> fastgate_diag::Result<Vec<String>> {
    let mut dropped = Vec::new();
    for shard in &record.shards {
        let mut mgmt = server::management(shard.port, password)
            .map_err(|e| sql_error("reach the server", &e))?;
        let dbs =
            crate::records::databases(&mut mgmt).map_err(|e| sql_error("list databases", &e))?;
        for db in dbs {
            if !db.name.starts_with(ident::TEMPLATE_PREFIX) || !due(dir, &db.name, KEEP, now) {
                continue;
            }
            if crate::template::retire(&mut mgmt, &db.name, password)? {
                dropped.push(db.name);
            }
        }
    }
    for name in &dropped {
        let _ = std::fs::remove_file(mark(dir, name));
    }
    dropped.sort();
    dropped.dedup();
    Ok(dropped)
}

/// Drop every template build on every shard of the server, and return their names. A build lives
/// only while its builder holds the server shared, so under the exclusive lock, which the caller
/// holds, every build is one a killed builder left.
pub(crate) fn drop_builds(record: &Record, password: &str) -> fastgate_diag::Result<Vec<String>> {
    let mut dropped = Vec::new();
    for shard in &record.shards {
        let mut mgmt = server::management(shard.port, password)
            .map_err(|e| sql_error("reach the server", &e))?;
        let dbs =
            crate::records::databases(&mut mgmt).map_err(|e| sql_error("list databases", &e))?;
        for db in dbs
            .into_iter()
            .filter(|d| d.name.starts_with(ident::BUILD_PREFIX))
        {
            if crate::template::drop_database(&mut mgmt, &db.name, password)? {
                dropped.push(db.name);
            }
        }
    }
    Ok(dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_template_marked_long_ago_is_due() {
        let dir = tempfile::tempdir().expect("temp");
        touch(dir.path(), "fgt_a").expect("touch");
        let now = SystemTime::now();
        assert!(!due(dir.path(), "fgt_a", KEEP, now));
        assert!(due(
            dir.path(),
            "fgt_a",
            KEEP,
            now + KEEP + Duration::from_secs(60)
        ));
        assert!(!due(dir.path(), "fgt_unmarked", KEEP, now + KEEP * 4));
    }
}
