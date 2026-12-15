use super::*;

#[test]
fn the_words_of_two_calls_read_back_as_given() {
    let first = ["ctest".to_owned(), "-j3".to_owned()];
    let second = ["ctest".to_owned()];
    let words = words(&[(Path::new("/w/1"), &first), (Path::new("/w/2"), &second)]);
    let read = calls(&words).expect("the calls");
    assert_eq!(
        read,
        [
            (PathBuf::from("/w/1"), &first[..]),
            (PathBuf::from("/w/2"), &second[..])
        ]
    );
    for broken in [
        &words[..3],
        &[][..],
        &["/w/1".to_owned(), "0".to_owned()][..],
    ] {
        assert!(calls(broken).is_err(), "{broken:?}");
    }
}

#[test]
fn an_exit_file_gives_a_status_or_none() {
    assert_eq!(status("8"), Some(8));
    assert_eq!(status(NO_STATUS), None);
    assert_eq!(status(""), None);
}

#[cfg(unix)]
#[test]
fn two_calls_run_at_once_and_each_line_comes_whole() {
    let dir = tempfile::tempdir().expect("a folder");
    let exits = [dir.path().join("1"), dir.path().join("2")];
    let long = "x".repeat(70_000);
    let script = |name: &str, code: &str| {
        let body = format!("for i in 1 2 3; do echo '{name} {long}'; done; {code}");
        vec!["sh".to_owned(), "-c".to_owned(), body]
    };
    let (first, second) = (script("one", "exit 0"), script("two", "kill -9 $$"));
    let words = words(&[(&exits[0], &first), (&exits[1], &second)]);
    let out = Mutex::new(Vec::new());
    run(&words, &out).expect("both calls ran");
    let out = String::from_utf8(out.into_inner().expect("the lines")).expect("text");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 6);
    for name in ["one", "two"] {
        let whole = format!("{name} {long}");
        assert_eq!(
            lines.iter().filter(|line| **line == whole).count(),
            3,
            "{name}"
        );
    }
    let read = |exit: &Path| fs::read_to_string(exit).expect("an exit file");
    assert_eq!(read(&exits[0]), "0");
    assert_eq!(status(&read(&exits[1])), None);
}
