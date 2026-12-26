//! Common bounds for reading inputs and placing watches on ignored trees.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

/// State that a tool keeps between runs, wherever the folder lies.
#[rustfmt::skip]
pub const TOOL_CACHES: &[&str] = &[
    "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".hypothesis", ".benchmarks",
    ".nyc_output", ".tox", ".nox", ".eggs", ".cache", ".parcel-cache", ".turbo", ".nx",
    ".angular", ".sass-cache", ".gradle",
];

/// State that Vite and Vitest keep directly below `node_modules`. In another place a folder with
/// such a name can hold what a build made, as `dist/.vite/manifest.json`, or a project's own code.
pub const NODE_CACHES: &[&str] = &[".vite", ".vite-temp", ".vitest"];

const REPORTS: &[&str] = &["coverage", "htmlcov", "test-results", "playwright-report"];

#[rustfmt::skip]
const LOCAL_SETTINGS: &[&str] = &[
    ".git", ".idea", ".vscode", ".vs", ".zed", ".fleet", ".history", ".direnv",
    ".claude", ".codex", ".cursor", ".gemini", ".grok", ".playwright-mcp",
];

/// Folders skipped by name where Git ignores the files. A recipe's copy can
/// also hold sources and settings under those names, so it skips fewer.
pub const CACHES: &[&[&str]] = &[TOOL_CACHES, &[".vite"], REPORTS, LOCAL_SETTINGS];

/// The file Cargo writes at the top of the folder it compiles in: what it knows of the compiler.
/// [`cargo_builds_in`] says which folders are Cargo's, because not all of them have one.
pub const CARGO_MARKER: &str = ".rustc_info.json";

/// The name of the file that marks a folder as a cache.
pub const CACHE_TAG: &str = "CACHEDIR.TAG";

/// What Cargo writes into the tag of each build folder that it makes.
pub const CARGO_TAG: &str = "\
Signature: 8a477f597d28d172789f06886806bc55
# This file is a cache directory tag created by cargo.
# For information about cache directory tags see https://bford.info/cachedir/
";

/// How the file begins that marks a folder as a cache, by the tag's own definition.
const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// The line after it in the tag of each version of Cargo.
const CARGO_LINE: &str = "# This file is a cache directory tag created by cargo.";

/// Who marked a folder as a cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Cargo,
    Other,
}

/// The cache tag of `folder`. One that cannot be read, or has no signature, is none.
pub fn cache_tag(folder: &Path) -> Option<Tag> {
    let file = crate::fs::regular::open(&folder.join(CACHE_TAG)).ok()??;
    let mut start = Vec::with_capacity(CARGO_TAG.len());
    let most = CARGO_TAG.len() as u64;
    file.take(most).read_to_end(&mut start).ok()?;
    let rest = start.strip_prefix(SIGNATURE.as_bytes())?;
    let rest = String::from_utf8_lossy(rest);
    Some(match rest.lines().nth(1) {
        Some(CARGO_LINE) => Tag::Cargo,
        _ => Tag::Other,
    })
}

/// Whether Cargo builds in `folder`, so that programs which it leaves for others to start lie
/// there. Its note on the compiler says so, or its tag. Only the tag is there when Cargo compiles
/// in a folder of its own (`build.build-dir`), and when it may keep no note
/// (`CARGO_CACHE_RUSTC_INFO=0`).
pub fn cargo_builds_in(folder: &Path) -> bool {
    let note = folder.join(CARGO_MARKER).symlink_metadata();
    note.is_ok_and(|meta| meta.is_file()) || cache_tag(folder) == Some(Tag::Cargo)
}

/// Makes the missing folder `build`, which `mark` tells a tool's cache by, as that tool would. A
/// tool such as Cargo marks only a folder that it makes itself. So a folder that is made for it
/// first would stay without its mark, and everything else would take it for a folder of files that
/// somebody left there. A folder that is there already stays as it is, because whoever made it
/// chose to mark it or not.
pub fn make_build_folder(build: &Path, mark: Option<&str>) -> io::Result<()> {
    if let Some(above) = build.parent() {
        fs::create_dir_all(above)?;
    }
    match fs::create_dir(build) {
        Ok(()) => {
            if let Some(mark) = mark {
                // Without its mark the folder still builds, as every one did that has none.
                let _ = fs::write(build.join(CACHE_TAG), mark);
            }
            Ok(())
        }
        Err(_) if build.is_dir() => Ok(()),
        Err(why) => Err(why),
    }
}

/// The files that Cargo locks in a profile's folder for a whole build. Versions differ in which.
pub const CARGO_LOCKS: [&str; 2] = [".cargo-build-lock", ".cargo-lock"];

/// Whether `folder` is a profile's, such as `target/debug`. Cargo leaves the programs there that it
/// built for others to start, and keeps the rest in folders of its own.
pub fn cargo_profile(folder: &Path) -> bool {
    CARGO_LOCKS.iter().any(|name| folder.join(name).is_file())
}

/// The file that CMake writes into each folder whose tests CTest can run.
const CTEST_LIST: &str = "CTestTestfile.cmake";

/// Whether the absolute `path` is a note that CTest writes in the folder whose tests it runs: how
/// long each test took, what failed last, the log, and the reports of a dashboard call. Each call
/// writes them anew. Tests may write into the same folder, so only names that CTest gives count.
pub fn ctest_note(path: &Path) -> bool {
    const FOLDER: &str = "Testing";
    // Most paths end here, before anything is taken apart.
    if !path.to_str().is_some_and(|path| path.contains(FOLDER)) {
        return false;
    }
    path.ancestors().skip(1).any(|folder| {
        let own = path.strip_prefix(folder).unwrap_or(path).iter();
        let own: Vec<_> = own.filter_map(|name| name.to_str()).collect();
        let noted = match own.as_slice() {
            ["TAG"] => true,
            ["Temporary", name] => temporary_note(name),
            [call, ..] => dashboard_call(call),
            [] => false,
        };
        noted && folder.ends_with(FOLDER) && folder.with_file_name(CTEST_LIST).is_file()
    })
}

/// Whether CTest gives this name to a file in its folder `Testing/Temporary`. It writes most of
/// them under a further ending first.
fn temporary_note(name: &str) -> bool {
    let name = name.split_once(".tmp").map_or(name, |(name, _)| name);
    let log = |start| name.starts_with(start) && name.ends_with(".log");
    matches!(name, "CTestCostData.txt" | "CTestCheckpoint.txt")
        || log("Last")
        || log("MemoryChecker.")
}

/// Whether CTest names the folder of a dashboard call so: by its start, as in `20260131-0900`.
fn dashboard_call(name: &str) -> bool {
    let digits =
        |text: &str, count| text.len() == count && text.bytes().all(|b| b.is_ascii_digit());
    let parts = name.split_once('-');
    parts.is_some_and(|(day, time)| digits(day, 8) && digits(time, 4))
}

/// Whether the file at the absolute `path` is one that a tool keeps for itself where it builds or
/// runs tests: Cargo's and fastgate's own in a folder that Cargo builds in, and CTest's notes. No
/// test reads one for its answer. Only known names in their known place are, because anything else
/// there, such as a program, can decide a test.
pub fn build_state(path: &Path) -> bool {
    let cargo = path.ancestors().skip(1).any(|folder| {
        let own = path.strip_prefix(folder).unwrap_or(path).components();
        // A name that is no text is none of the known ones.
        let own: Option<Vec<_>> = own.map(|name| name.as_os_str().to_str()).collect();
        let Some(own) = own else { return false };
        match own.as_slice() {
            [CARGO_MARKER] => true,
            [ours, _, ..] if ours.starts_with(".fastgate-") => cargo_builds_in(folder),
            [".cargo-lock" | ".cargo-build-lock" | ".cargo-artifact-lock"]
            | [".fingerprint" | "incremental", _, ..]
            | ["build", _, _, "fingerprint", _, ..] => cargo_profile(folder),
            _ => false,
        }
    });
    cargo || ctest_note(path)
}

/// A folder counts by content up to these sizes, and by path, size and time above them.
pub const READ_FILES: usize = 5_000;
pub const READ_BYTES: u64 = 256 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_made_for_a_tool_holds_its_mark_and_one_that_is_there_stays() {
        let dir = tempfile::tempdir().unwrap();
        let tag = |folder: &str| fs::read_to_string(dir.path().join(folder).join(CACHE_TAG)).ok();
        let make = |folder: &str, mark| make_build_folder(&dir.path().join(folder), mark).unwrap();
        make("a/target", Some(CARGO_TAG));
        assert_eq!(tag("a/target").as_deref(), Some(CARGO_TAG));
        assert_eq!(tag("a"), None, "only the build folder is one");
        make("plain", None);
        make("plain", Some(CARGO_TAG));
        assert_eq!(tag("plain"), None, "somebody made it before");
        fs::write(dir.path().join("file"), "").unwrap();
        assert!(make_build_folder(&dir.path().join("file"), None).is_err());
    }

    #[test]
    fn cargo_builds_where_its_note_or_its_tag_is() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str, file: &str, text: &str| {
            let folder = dir.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(file), text).unwrap();
            (cargo_builds_in(&folder), cache_tag(&folder))
        };
        assert_eq!(folder("noted", CARGO_MARKER, "{}"), (true, None));
        assert_eq!(
            folder("tagged", CACHE_TAG, CARGO_TAG),
            (true, Some(Tag::Cargo))
        );
        // The last lines differ between versions of Cargo.
        let older = format!("{SIGNATURE}\n{CARGO_LINE}\n# For information, see:\n");
        assert_eq!(folder("older", CACHE_TAG, &older).1, Some(Tag::Cargo));
        let other = format!("{SIGNATURE}\n# This file is a cache directory tag of pytest.\n");
        assert_eq!(
            folder("other", CACHE_TAG, &other),
            (false, Some(Tag::Other))
        );
        assert_eq!(
            folder("bare", CACHE_TAG, SIGNATURE),
            (false, Some(Tag::Other))
        );
        assert_eq!(folder("unsigned", CACHE_TAG, CARGO_LINE), (false, None));
    }

    #[test]
    fn ctest_keeps_only_its_own_names_beside_its_list_of_tests() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        for folder in [&build, &build.join("absl/strings")] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join(CTEST_LIST), "").unwrap();
        }
        for own in [
            "Testing/Temporary/CTestCostData.txt",
            "Testing/Temporary/CTestCostData.txt.tmp",
            "Testing/Temporary/CTestCheckpoint.txt",
            "Testing/Temporary/LastTest.log",
            "Testing/Temporary/LastTest.log.tmp1a2b",
            "Testing/Temporary/LastTestsFailed_20260131-0900.log",
            "Testing/Temporary/MemoryChecker.7.log",
            "absl/strings/Testing/Temporary/CTestCostData.txt",
            "Testing/TAG",
            "Testing/20260131-0900",
            "Testing/20260131-0900/Test.xml",
        ] {
            assert!(ctest_note(&build.join(own)), "{own}");
            assert!(build_state(&build.join(own)), "{own}");
        }
        for other in [
            // What tests write there, and a folder that a project gave this name.
            "Testing/Temporary/image.png",
            "Testing/Temporary/Last",
            "Testing/Temporary/deep/CTestCostData.txt",
            "Testing/Temporary",
            "Testing/bin/unit",
            "Testing/2026-01-31/data.json",
            "CTestCostData.txt",
            "Temporary/CTestCostData.txt",
            "myTesting/Temporary/CTestCostData.txt",
            // No list of tests beside it.
            "other/Testing/Temporary/CTestCostData.txt",
        ] {
            assert!(!build_state(&build.join(other)), "{other}");
        }
    }

    #[test]
    fn only_known_names_in_their_known_place_are_a_builds_own_state() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("target");
        for profile in ["debug", "wasm32-wasip1/release"] {
            fs::create_dir_all(build.join(profile)).unwrap();
            fs::write(build.join(profile).join(CARGO_LOCKS[1]), "").unwrap();
        }
        fs::write(build.join(CARGO_MARKER), "{}").unwrap();
        for own in [
            ".rustc_info.json",
            ".fastgate-build-guard/u-1.rec",
            "debug/.cargo-artifact-lock",
            "debug/.fingerprint/app-1/lib-app.json",
            "debug/incremental/app-1/s-a/query-cache.bin",
            "debug/build/app/1/fingerprint/lib-app",
            "wasm32-wasip1/release/incremental/app-1/s-a/dep-graph.bin",
        ] {
            assert!(build_state(&build.join(own)), "{own}");
        }
        for other in [
            "debug/app",
            "debug/app.d",
            "debug/deps/libapp.rlib",
            "debug/build/app/1/out/bindings.rs",
            // The output of a crate with the name of one of Cargo's folders.
            "debug/build/incremental/1/out/table.rs",
            "debug/build/app/1/out/incremental/table.rs",
            "debug/unknown",
            "tmp/incremental/data.json",
        ] {
            assert!(!build_state(&build.join(other)), "{other}");
        }
        // The same names where Cargo does not build.
        for elsewhere in [
            ".fastgate-notes/a",
            "incremental/a",
            "build/a/b/fingerprint/c",
        ] {
            assert!(!build_state(&dir.path().join(elsewhere)), "{elsewhere}");
        }
    }
}
