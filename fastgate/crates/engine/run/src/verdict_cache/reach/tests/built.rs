//! The folders that a command's words say it builds in.

use super::super::built_in;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The folders of `words` below the folder it starts in.
fn folders(words: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
    let env: BTreeMap<_, _> = env
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let found = built_in(
        &words,
        Path::new("/none/here"),
        &env,
        &mut Default::default(),
    );
    let below = |path: PathBuf| match path.strip_prefix("/none/here") {
        Ok(below) => below.display().to_string(),
        Err(_) => path.display().to_string(),
    };
    found.into_iter().map(below).collect()
}

fn of_shell(body: &str) -> Vec<String> {
    folders(&["sh", "-c", body], &[])
}

#[test]
fn cmake_and_ninja_name_the_folder_they_build_in() {
    for (words, folder) in [
        (&["cmake", "--build", "build"][..], "build"),
        (&["cmake", "--build", "./out/../build/", "-j8"], "build"),
        (&["cmake", "--build", "."], ""),
        (
            &["cmake", "--build", "/elsewhere/build"],
            "/elsewhere/build",
        ),
        (&["/usr/bin/cmake", "--build", "build"], "build"),
        (&["ninja", "-C", "build", "unit"], "build"),
        (&["ninja", "-j4", "-Cbuild"], "build"),
        (&["ninja", "unit"], ""),
        (&["env", "CC=clang", "ninja", "-C", "build"], "build"),
    ] {
        assert_eq!(folders(words, &[]), [folder], "{words:?}");
    }
}

#[test]
fn a_shell_line_builds_where_its_own_words_lead() {
    for (body, found) in [
        (
            "cmake --build build -j\"$FASTGATE_LEASE_THREADS\" && ctest --test-dir build",
            &["build"][..],
        ),
        ("cd build && cmake .. && ninja", &["build"]),
        ("cd a; cd b; ninja", &["a/b"]),
        ("(cd a && ninja) && (cd b && ninja)", &["a", "b"]),
        ("cd a && sh -c 'cd b && ninja' && ninja", &["a", "a/b"]),
        ("if true; then ninja -C a; else ninja -C b; fi", &["a", "b"]),
        ("x=$(cd a && pwd); ninja", &[""]),
        ("dir=out; cmake --build \"$dir\"", &["out"]),
        ("cmake --build \"$PWD/build\"", &["build"]),
        ("cd a && cmake --build $PWD/build", &["a/build"]),
    ] {
        assert_eq!(of_shell(body), found, "{body}");
    }
}

#[test]
fn a_folder_that_only_the_run_knows_is_left_out() {
    for body in [
        "cmake --build \"$FASTGATE_RUN_DIR/build\"",
        "ninja -C \"${OUT:-build}\"",
        "dir=$(mktemp -d); cmake --build $dir",
        "cd \"$OUT\" && ninja",
        "cd && ninja",
        "cd - && ninja",
    ] {
        assert_eq!(of_shell(body), [""; 0], "{body}");
    }
    let words = ["cmake", "--build", "${OUT}/build"];
    assert_eq!(folders(&words, &[("OUT", "out")]), ["out/build"]);
}

/// Such tools keep their own order, or two of their commands in one folder are normal.
#[test]
fn other_words_name_no_folder() {
    for body in [
        "make unit",
        "make -C build unit",
        "cmake -S . -B build",
        "cargo test",
        "command -v ninja",
        "pip install ninja",
        "echo cmake --build build",
        "ctest --test-dir build",
    ] {
        assert_eq!(of_shell(body), [""; 0], "{body}");
    }
}

/// A preset stands for one folder, whichever that is.
#[test]
fn one_preset_is_one_folder() {
    let one = folders(&["cmake", "--build", "--preset", "ci"], &[]);
    assert_eq!(one.len(), 1);
    assert_eq!(folders(&["cmake", "--build", "--preset=ci"], &[]), one);
    assert_ne!(folders(&["cmake", "--build", "--preset", "dev"], &[]), one);
}

#[test]
fn a_program_is_found_where_the_words_start_it() {
    let starts = |words: &[&str]| {
        let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        super::super::starts(&words, "ctest")
    };
    for words in [
        &["ctest", "--test-dir", "build"][..],
        &["/usr/bin/ctest"],
        &["env", "CTEST_PARALLEL_LEVEL=4", "ctest"],
        &["mise", "exec", "--", "ctest"],
        &["mise", "exec", "cmake@4", "--", "sh", "-c", "cd b && ctest"],
        &["sh", "-c", "cmake --build b && ctest --test-dir b"],
        &["bash", "-ec", "if make; then (cd b; ctest); fi"],
    ] {
        assert!(starts(words), "{words:?}");
    }
    for words in [
        &["cmake", "--build", "build"][..],
        &["sh", "ctest.sh"],
        &[
            "sh",
            "-c",
            "echo ctest; command -v ctest; pip install ctest",
        ],
        &["cat", "ctest"],
        &[],
    ] {
        assert!(!starts(words), "{words:?}");
    }
}
