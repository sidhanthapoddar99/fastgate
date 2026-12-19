use fastgate_cache::declared::FoundFiles;

fn left_behind(
    target: &str,
    appeared: &FoundFiles,
    exclude: Option<&str>,
    written: &FoundFiles,
) -> Option<String> {
    super::left_behind(target, appeared, exclude, written, &Default::default())
}

fn found(paths: &[&str], more: usize) -> FoundFiles {
    let mut found = FoundFiles::default();
    found.files = paths.iter().map(std::path::PathBuf::from).collect();
    found.more = more;
    found
}

#[test]
fn nothing_that_appeared_says_nothing() {
    let none = FoundFiles::default();
    assert_eq!(left_behind("t", &none, None, &none), None);
}

#[test]
fn one_file_that_appeared_is_named_with_its_exclusion() {
    let text = left_behind(
        "t",
        &found(&["dist/new.txt"], 0),
        Some("dist"),
        &FoundFiles::default(),
    );
    assert_eq!(
        text.as_deref(),
        Some(
            "While `t` ran, `dist/new.txt` appeared, which Git does not track and its pass \
             counts. The pass is stored as the files were before the run, so the next run counts \
             them and starts `t` again. If no test reads what a run leaves there, add `dist` to \
             `[cache] exclude`"
        )
    );
}

#[test]
fn past_five_names_the_rest_are_counted() {
    let paths = ["g/1", "g/2", "g/3", "g/4", "g/5", "g/6", "g/7"];
    let text = left_behind("t", &found(&paths, 3), Some("g"), &FoundFiles::default());
    let text = text.expect("a warning");
    assert!(
        text.contains("`g/1`, `g/2`, `g/3`, `g/4`, `g/5` and 5 more files appeared"),
        "{text}"
    );
}

#[test]
fn only_files_the_target_writes_promise_a_reuse_from_the_run_after_next() {
    let none = FoundFiles::default();
    let written = found(&["gen/a.d.ts", "gen/b.d.ts"], 0);
    let text = left_behind("t", &none, None, &written).expect("a warning");
    assert_eq!(
        text,
        "While `t` ran, `gen/a.d.ts` and `gen/b.d.ts` appeared, which its config says it writes. \
         The pass is stored as the files were before the run, so the next run counts them and \
         starts `t` again. As `t` writes them, the run after that reuses the pass"
    );
    let text = left_behind("t", &found(&["x/new"], 0), Some("x"), &written).expect("a warning");
    assert!(
        text.starts_with(
            "While `t` ran, `x/new` appeared, which Git does not track and its pass counts, \
             and `gen/a.d.ts` and `gen/b.d.ts` appeared, which its config says it writes."
        ),
        "{text}"
    );
    assert!(text.ends_with("add `x` to `[cache] exclude`"), "{text}");
    // A file that no line declares may differ again, so no reuse is promised.
    assert!(!text.contains("reuses"), "{text}");
}

#[test]
fn protected_ignored_created_files_never_supply_an_exclusion() {
    let created = found(&[".env.private-key", "visible.txt"], 0);
    let written = found(&[".env.private-output"], 0);
    let text = left_behind("t", &created, Some(".env.private-key"), &written).unwrap();
    assert!(text.contains("visible.txt") && text.contains("protected"));
    assert!(!text.contains(".env") && !text.contains("exclude"));
}
