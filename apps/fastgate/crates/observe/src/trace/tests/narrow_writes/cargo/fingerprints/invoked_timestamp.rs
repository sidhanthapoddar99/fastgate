use super::*;

fn stat_of(run: &Case) -> String {
    format!(
        "1 statx(AT_FDCWD</p>, \"{}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {{stx_mode=S_IFREG|0600}}) = 0\n",
        run.path.display()
    )
}

#[test]
fn the_verified_cargo_marker_write_can_be_followed_by_an_exact_stat() {
    let run = Case::named("invoked.timestamp");
    let log = run.log(&format!(
        "{}{}{}",
        run.replace(),
        run.write(),
        stat_of(&run)
    ));
    let [witness] = log.cargo_fingerprints() else {
        panic!("expected the Cargo timestamp rewrite");
    };
    assert_eq!(witness.path(), run.path);
    assert!(witness.is_invoked_timestamp());
    assert!(witness.old_reads().is_empty());
    assert_eq!(witness.before(), witness.after());
    assert!(
        log.questions()
            .iter()
            .any(|question| question.act == Act::Stat)
    );
}

#[test]
fn the_marker_must_not_be_statted_or_read_before_its_positive_write() {
    let run = Case::named("invoked.timestamp");
    let replace = run.replace();
    let write = run.write();
    let stat = stat_of(&run);
    for events in [
        format!("{stat}{replace}{write}"),
        format!("{}{replace}{write}", run.read(1)),
        format!("{replace}{stat}{write}"),
    ] {
        assert!(run.log(&events).cargo_fingerprints().is_empty(), "{events}");
    }
}

#[test]
fn a_foreign_writer_or_a_different_name_cannot_supply_marker_credit() {
    let run = Case::named("invoked.timestamp");
    let rustc = run.setup.program.with_file_name("rustc");
    let child = format!(
        "1 vfork() = 2\n2 execve(\"{}\", [\"rustc\"], 0x0) = 0\n",
        rustc.display()
    );
    let replace = run.replace().replacen('1', "2", 1);
    let write = write(2, 5, &run.path);
    assert!(
        run.log(&format!("{child}{replace}{write}{EXIT}{}", stat_of(&run)))
            .cargo_fingerprints()
            .is_empty()
    );

    let run = Case::named("other.timestamp");
    let log = run.log(&format!(
        "{}{}{}",
        run.replace(),
        run.write(),
        stat_of(&run)
    ));
    let [witness] = log.cargo_fingerprints() else {
        panic!("the exact enrolled file is eligible for ordinary overwrite proof");
    };
    assert!(!witness.is_invoked_timestamp());
    assert!(witness.overwrite_calls().is_some());
}
