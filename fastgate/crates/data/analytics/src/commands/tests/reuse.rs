//! What a reused pass saved: the time of the target's last whole pass, looked for only among the
//! project's newest commands, so a write never walks every command the store keeps.

use super::*;

/// The saved time each reuse of `t` was given, by command.
fn saved(dir: &Path, id: &str) -> Option<i64> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    reader
        .connection()
        .query_row(
            "SELECT saved_ns FROM command_reused WHERE command_id = ?1",
            [id],
            |row| row.get(0),
        )
        .expect("a reuse")
}

fn reusing(id: &str, at: i64) -> Command {
    let mut c = command(id, at);
    c.reused = vec![Reused {
        target: "t".into(),
        origin: "a run the history no longer holds".into(),
        saved: None,
        saved_bytes: None,
    }];
    c
}

#[test]
fn a_reuse_saves_the_last_whole_pass_only_while_it_is_among_the_newest_thousand() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut pass = command("pass", NOON - 3_600_000);
    pass.targets.push(cost("t", Ok(1)));
    keep(&mut store, &pass);
    keep(&mut store, &reusing("soon", NOON - 3_500_000));
    let three_s = Some(3_000_000_000);
    assert_eq!(saved(dir.path(), "soon"), three_s);
    for n in 0..1_000 {
        keep(
            &mut store,
            &command(&format!("other{n}"), NOON - 3_000_000 + n),
        );
    }
    keep(&mut store, &reusing("late", NOON));
    assert_eq!(saved(dir.path(), "late"), None, "too far back to look for");
}
