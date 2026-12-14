//! What each worktree keeps as its own while it shares compiled files: the files it reads, and the
//! tests that the skip list leaves out.

use super::{LIB_LISTS, Shared};
use crate::common::{assert_reused, write};
use crate::runners::cmake::project::{CONFIG, passes};
use std::fs;
use std::path::Path;

#[test]
fn a_source_that_names_its_own_path_opens_its_own_files() {
    let test = "#include \"limit.h\"\n#include <fstream>\n#include <string>\nint main() {
  std::string file = __FILE__, data;
  std::ifstream(file.substr(0, file.rfind('/')) + \"/data.txt\") >> data;
  return data == DATA && limit() == 10 ? 0 : 1; }\n";
    let lists = LIB_LISTS.replace(
        "add_test",
        "file(STRINGS data.txt data)\ntarget_compile_definitions(limit_test PRIVATE DATA=\"${data}\")\nadd_test",
    );
    let files = [
        ("lib/limit_test.cpp", test),
        ("lib/data.txt", "main\n"),
        ("lib/CMakeLists.txt", &lists),
    ];
    let Some(shared) = Shared::of(&files) else {
        return;
    };
    fs::write(shared.other.join("lib/data.txt"), "other\n").expect("the data");
    passes(&shared.main());
    passes(&shared.other());
}

#[test]
fn the_skip_list_leaves_one_test_out_in_each_worktree() {
    let test = "#include \"limit.h\"\nint main(int n, char **) { return limit() == 10 && n == 1 ? 0 : 1; }\n";
    let lists = format!("{LIB_LISTS}add_test(NAME fails COMMAND limit_test more)\n");
    let skip = "[[skip]]\ncase = 'limit_test fails'\nreason = 'r'\nuntil = 2999-01-01\n";
    let files = [
        ("lib/limit_test.cpp", test),
        ("lib/CMakeLists.txt", &lists),
        (".fastgate/skip.toml", skip),
    ];
    let Some(shared) = Shared::of(&files) else {
        return;
    };
    for did in ["miss", "hit"] {
        let (doc, exit) = match did {
            "miss" => shared.main(),
            _ => shared.other(),
        };
        shared.did([did, did]);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
        assert_eq!(doc["cases"]["skipped"], 1, "{doc:#}");
        let left_out = &doc["targets"][0]["skip_list"][0]["case"];
        assert_eq!(left_out, "limit_test fails", "{doc:#}");
    }
    // A person who names the test gets it.
    let asked = ["c", "--case", "limit_test fails"];
    let (doc, exit) = shared.project.run_in(&shared.other, &asked, &[]);
    assert_eq!((exit, &doc["cases"]["failed"]), (1, &1.into()), "{doc:#}");
}

/// Git does not hold these files, so each worktree has its own.
#[test]
fn each_worktree_reads_its_own_private_files_as_without_sharing() {
    let test =
        "#include \"mine.h\"\n#include <fstream>\n#include <string>\nint main(int, char **words) {
  std::string read;
  std::ifstream(words[1]) >> read;
  return read == MINE && read == DATA ? 0 : 1; }\n";
    let private = "${CMAKE_SOURCE_DIR}/.fastgate/local";
    let lists = LIB_LISTS.replace("COMMAND limit_test", "COMMAND limit_test PRIVATE/data.txt")
        + "configure_file(PRIVATE/data.txt ${CMAKE_BINARY_DIR}/data.txt)
file(STRINGS ${CMAKE_BINARY_DIR}/data.txt data)
target_compile_definitions(limit_test PRIVATE DATA=\"${data}\")
target_include_directories(limit_test PRIVATE PRIVATE)\n";
    let lists = lists
        .replace("PRIVATE/", &format!("{private}/"))
        .replace("PRIVATE PRIVATE", &format!("PRIVATE {private}"));
    let off = format!("{CONFIG}share-compiles = false\n");
    for config in [off.as_str(), CONFIG] {
        let files = [
            ("lib/limit_test.cpp", test),
            ("lib/CMakeLists.txt", &lists),
            (".fastgate/.gitignore", "local/\n"),
            ("fastgate.toml", config),
        ];
        let Some(shared) = Shared::of(&files) else {
            return;
        };
        let main = shared.project.sample.dir.path();
        let header = |root: &Path, text: &str| {
            let line = format!("#define MINE \"{text}\"\n");
            write(root, ".fastgate/local/mine.h", &line);
        };
        let data = |root: &Path, text: &str| write(root, ".fastgate/local/data.txt", text);
        let run = |root: &Path| shared.project.run_in(root, &["c"], &[shared.env()]);
        for (root, text) in [(main, "main"), (&shared.other, "other")] {
            header(root, text);
            data(root, text);
            passes(&run(root));
        }
        assert_eq!(shared.asked().is_empty(), config != CONFIG);
        // A change there ends the stored pass and reaches the compile, the configure and the test.
        header(&shared.other, "next");
        let (doc, exit) = run(&shared.other);
        assert_eq!(exit, 1, "{config}{doc:#}");
        data(&shared.other, "next");
        let (doc, exit) = run(&shared.other);
        assert_eq!(exit, 0, "{config}{}", doc["failures"]);
        assert_reused(&run(main).0, &["c"]);
    }
}
