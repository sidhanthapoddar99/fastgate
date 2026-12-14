use super::*;
use std::time::Duration;

#[test]
fn a_file_that_changed_or_went_since_the_call_started_is_seen() {
    let dir = tempfile::tempdir().expect("a folder");
    let header = dir.path().join("my x.h");
    fs::write(&header, "1").expect("a header");
    let list = format!(
        "a.o: {}\n",
        header.display().to_string().replace(' ', "\\ ")
    );
    let soon = || {
        let (seconds, nanos) = now();
        (seconds + 1, nanos)
    };
    assert!(!changed(&list, soon()));
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!changed(&list, now()));
    let since = now();
    fs::write(&header, "2").expect("a new text");
    assert!(changed(&list, since));
    fs::remove_file(&header).expect("the header goes");
    assert!(changed(&list, soon()));
}

#[test]
fn only_a_compile_with_a_list_of_its_files_asks_ccache() {
    let words = |text: &str| -> Vec<OsString> { text.split(' ').map(OsString::from).collect() };
    let compile = words("-O2 -MD -MT a.o -MF a.o.d -o a.o -c /src/a.c");
    let call = Call::of(&compile).expect("a compile");
    assert_eq!(
        (call.source, call.list),
        (Path::new("/src/a.c"), Path::new("a.o.d"))
    );
    for other in ["--version", "-o a a.o", "-o a.o -c a.c", "-E -MF a.d a.c"] {
        assert!(Call::of(&words(other)).is_none(), "{other}");
    }
}
