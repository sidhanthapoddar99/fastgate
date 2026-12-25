use super::*;

#[test]
fn a_pending_output_can_become_a_marker_during_recovery() {
    for remove in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let parent = Claimed::claim(&temp.path().join("resource")).unwrap();
        let data = parent.claim_child("data").unwrap();
        data.write_once("output-1", b"ADMIN_TOKEN=fixture").unwrap();
        assert!(
            published_or_pending(&parent, |parent| {
                parent.write_once(SECRET, b"")?;
                data.remove("output-1")?;
                if remove {
                    std::fs::remove_dir(data.path()).unwrap();
                }
                pending_output(parent)
            })
            .unwrap()
        );
    }
}

#[test]
fn an_existing_recovery_area_still_needs_a_durable_parent() {
    let home = tempfile::tempdir().unwrap();
    let area = Area::Resources.path(home.path());
    // A creator has made the directory but has not flushed its parent yet.
    std::fs::create_dir(&area).unwrap();
    let result = ensure_area(home.path(), |dir| {
        assert_eq!(dir, home.path());
        Err(std::io::Error::other("simulated flush failure"))
    });
    assert!(result.is_err());
}

#[test]
fn resource_staging_crash_only_erases_the_claimed_private_files() {
    struct Record(std::cell::Cell<bool>);
    impl Journal for Record {
        fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
            assert!(old.is_some() && new.is_none());
            self.0.set(true);
            Ok(())
        }
    }
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(Area::Resources.path(home.path())).unwrap();
    let mut entry =
        fastgate_resources::Owner::new("home", "commands", "test", 1).intent("service", 1);
    let parent = Claimed::claim(&path(home.path(), &entry)).unwrap();
    let data = parent.claim_child("data").unwrap();
    entry.stop = Some(Stop {
        folder: parent.identity(),
        data: data.identity(),
        order: 0,
        runner_memory: 128 << 20,
        cleanup_scope: None,
        retried: false,
        phase: Phase::Staging,
    });
    parent.write_once(RECORD, b"incomplete record").unwrap();
    let journal = Record(std::cell::Cell::new(false));
    recover_resource(
        home.path(),
        &entry,
        &journal,
        false,
        &Session::new().unwrap(),
        |_| panic!("staging ran a command"),
    )
    .unwrap();
    assert!(journal.0.get() && !parent.path().exists());
}
