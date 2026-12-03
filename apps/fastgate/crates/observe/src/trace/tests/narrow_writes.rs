//! The narrow log's write rules: an exclusive create is an output, and a write that could change
//! bytes the run did not make, outside declared scratch, refuses the log.

use super::narrow::{log, narrow_in, refusal, unsupported};
use super::*;

const REWRITE: &str = "a write to a file the run did not make, outside declared scratch";

mod cargo;

#[test]
fn an_append_outside_scratch_refuses_and_an_exclusive_create_is_an_output() {
    let append = "1 openat(AT_FDCWD</p>, \"log.txt\", O_WRONLY|O_APPEND) = 3</p/log.txt>\n";
    assert_eq!(refusal(append), unsupported(REWRITE));
    let inside = narrow_in(append, &["/p"]).into_questions(Some(0));
    assert_eq!(inside.expect("scratch allows it").questions().len(), 2);
    let log = log(concat!(
        "1 openat(AT_FDCWD</p>, \"out.json\", O_WRONLY|O_CREAT|O_EXCL|O_CLOEXEC, 0644) = 3</p/out.json>\n",
        "1 openat(AT_FDCWD</p>, \"out.json\", O_RDWR) = 4</p/out.json>\n",
        "1 newfstatat(AT_FDCWD</p>, \"out.json\", 0x1, 0) = 0\n",
    ));
    assert_eq!(log.outputs().len(), 1);
    assert_eq!(log.outputs()[0].path, Path::new("out.json"));
    assert_eq!(log.outputs()[0].order, 1);
    let later: Vec<_> = log.questions()[1..].iter().map(|q| q.order).collect();
    assert_eq!(later, [2, 3]);
}

#[test]
fn an_exclusive_create_after_a_question_about_it_stays_a_question() {
    for earlier in [
        "1 newfstatat(AT_FDCWD</p>, \"out/x\", 0x1, 0) = -1 ENOENT (No such file or directory)\n",
        "1 access(\"./out\", F_OK) = -1 ENOENT (No such file or directory)\n",
    ] {
        let log = log(&format!(
            "{earlier}1 openat(AT_FDCWD</p>, \"out\", O_WRONLY|O_CREAT|O_EXCL, 0644) = 3</p/out>\n"
        ));
        assert!(log.outputs().is_empty(), "{earlier}");
        assert_eq!(log.questions().len(), 3, "{earlier}");
    }
}

#[test]
fn a_write_is_allowed_to_the_runs_own_files_and_to_no_file() {
    log(concat!(
        "1 mkdir(\"/tmp/run.1\", 0700) = 0\n",
        "1 openat(AT_FDCWD</p>, \"/tmp/run.1/a\", O_WRONLY|O_CREAT|O_TRUNC, 0644) = 3</tmp/run.1/a>\n",
        "1 openat(AT_FDCWD</p>, \"/dev/null\", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 4</dev/null<char 1:3>>\n",
        "1 openat(AT_FDCWD</p>, \"/dev/stderr\", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 5<pipe:[9]>\n",
        "1 openat(AT_FDCWD</p>, \"lock\", O_RDONLY|O_CREAT, 0644) = 6</p/lock>\n",
        "1 openat(AT_FDCWD</p>, \"ro\", O_RDWR) = -1 EACCES (Permission denied)\n",
    ));
    for events in [
        "1 openat(AT_FDCWD</p>, \"out.txt\", O_WRONLY|O_CREAT|O_TRUNC, 0644) = 3</p/out.txt>\n",
        "1 creat(\"c\", 0644) = 3</p/c>\n",
        "1 truncate(\"data\", 0) = 0\n",
        "1 mkdir(\"/tmp/run.1\", 0700) = 0\n1 openat(AT_FDCWD</p>, \"/tmp/run.1/../x\", O_RDWR) = 3</tmp/x>\n",
    ] {
        assert_eq!(refusal(events), unsupported(REWRITE), "{events}");
    }
    // Each declared scratch directory allows rewrites, such as Cargo's build directory and the
    // lock in its home.
    let rewrites = concat!(
        "1 openat(AT_FDCWD</p>, \"target/lib.rmeta\", O_RDWR|O_TRUNC) = 3</p/target/lib.rmeta>\n",
        "1 openat(AT_FDCWD</p>, \"/h/.cargo/.package-cache\", O_RDWR|O_CREAT|O_CLOEXEC, 0644) = 4</h/.cargo/.package-cache>\n",
    );
    let both = narrow_in(rewrites, &["/p/target", "/h/.cargo"]);
    assert!(both.into_questions(Some(0)).is_ok());
    let one = narrow_in(rewrites, &["/p/target"]).into_questions(Some(0));
    assert_eq!(one, Err(unsupported(REWRITE)));
}

#[test]
fn a_name_the_run_emptied_or_filled_from_elsewhere_is_no_longer_its_own() {
    let made = "1 mkdir(\"/tmp/w\", 0700) = 0\n";
    for events in [
        format!(
            "{made}1 rmdir(\"/tmp/w\") = 0\n\
             1 rename(\"/p/data\", \"/tmp/w\") = 0\n\
             1 openat(AT_FDCWD</p>, \"/tmp/w/input.txt\", O_RDWR) = 3</tmp/w/input.txt>\n"
        ),
        format!(
            "{made}1 rename(\"/p/data\", \"/tmp/w/data\") = 0\n\
             1 openat(AT_FDCWD</p>, \"/tmp/w/data\", O_RDWR) = 3</tmp/w/data>\n"
        ),
        format!(
            "{made}1 linkat(AT_FDCWD</p>, \"/p/data\", AT_FDCWD</p>, \"/tmp/w/data\", 0) = 0\n\
             1 openat(AT_FDCWD</p>, \"/tmp/w/data\", O_WRONLY|O_TRUNC) = 3</tmp/w/data>\n"
        ),
        concat!(
            "1 openat(AT_FDCWD</p>, \"/tmp/f\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 3</tmp/f>\n",
            "1 unlink(\"/tmp/f\") = 0\n",
            "1 rename(\"/p/data\", \"/tmp/f\") = 0\n",
            "1 openat(AT_FDCWD</p>, \"/tmp/f\", O_RDWR) = 4</tmp/f>\n",
        )
        .to_owned(),
        format!(
            "{made}1 openat(AT_FDCWD</p>, \"/tmp/w/out\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 3</tmp/w/out>\n\
             1 renameat2(AT_FDCWD</p>, \"/tmp/w/out\", AT_FDCWD</p>, \"/p/data\", RENAME_EXCHANGE) = 0\n\
             1 openat(AT_FDCWD</p>, \"/tmp/w/out\", O_RDWR) = 4</tmp/w/out>\n"
        ),
        format!(
            "{made}1 rename(\"/p/data\", \"/tmp/w/../w/d\") = 0\n\
             1 openat(AT_FDCWD</p>, \"/tmp/w/d\", O_RDWR) = 3</tmp/w/d>\n"
        ),
    ] {
        assert_eq!(refusal(&events), unsupported(REWRITE), "{events}");
    }
}

#[test]
fn the_runs_own_file_moved_or_made_again_stays_its_own() {
    let made = "1 mkdir(\"/tmp/w\", 0700) = 0\n";
    log(&format!(
        "{made}1 openat(AT_FDCWD</p>, \"/tmp/w/out.tmp\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 3</tmp/w/out.tmp>\n\
         1 rename(\"/tmp/w/out.tmp\", \"/tmp/w/out\") = 0\n\
         1 openat(AT_FDCWD</p>, \"/tmp/w/out\", O_RDWR) = 4</tmp/w/out>\n\
         1 rmdir(\"/tmp/w\") = -1 ENOTEMPTY (Directory not empty)\n\
         1 unlink(\"/tmp/w/out\") = 0\n\
         1 rmdir(\"/tmp/w\") = 0\n\
         {made}1 openat(AT_FDCWD</p>, \"/tmp/w/again\", O_RDWR|O_CREAT|O_TRUNC, 0600) = 5</tmp/w/again>\n"
    ));
}
