//! What must hold once the children are done.

use super::children::project_path;
use super::payload::{payload, whole};
use super::reader::batch_faults;
use super::run::integrity;
use super::{KILLED, PROJECTS, ROUNDS, ROWS, SHARED_PROJECT, VICTIM, WRITERS};
use fastgate_analytics::{Reader, store::MIGRATIONS};
use fastgate_store::Area;
use std::path::Path;

/// Every finished writer's rounds and last file are there, every killed writer left whole batches
/// with no gap, the killed transaction left nothing, and every file is whole.
pub(crate) fn final_state(root: &Path) {
    assert_eq!(integrity(root), "ok");
    let r = Reader::open(&Area::Store.path(root), MIGRATIONS).expect("reader");
    let counts: Vec<(String, u32)> = r
        .connection()
        .prepare(
            "SELECT value, count(*) FROM meta WHERE key <> 'oldest_usable_schema' GROUP BY value",
        )
        .and_then(|mut st| {
            st.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        })
        .expect("counts");
    assert_eq!(batch_faults(&counts), Vec::<String>::new());
    for n in (0..WRITERS).filter(|n| !KILLED.contains(n)) {
        let rounds = counts
            .iter()
            .filter(|(v, _)| v.starts_with(&format!("w{n}-r")))
            .count();
        assert_eq!(rounds as u32, ROUNDS, "writer {n}'s rounds");
        let own = project_path(root, PROJECTS[n as usize % PROJECTS.len()]);
        let bytes = std::fs::read(own.join(format!("writer-{n}.bin"))).expect("own file");
        assert_eq!(bytes, payload(n, ROUNDS - 1), "writer {n}'s last file");
    }
    let total: u32 = counts.iter().map(|(_, n)| n).sum();
    assert_eq!(total % ROWS, 0);
    let shared = project_path(root, SHARED_PROJECT);
    assert_eq!(
        std::fs::read(shared.join("victim.bin")).expect("victim"),
        payload(VICTIM, 0)
    );
    assert!(whole(
        &std::fs::read(shared.join("contended.bin")).expect("contended")
    ));
}
