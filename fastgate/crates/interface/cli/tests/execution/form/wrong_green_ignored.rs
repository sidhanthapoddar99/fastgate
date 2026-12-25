//! A file that Git ignores, such as one that was built by hand, counts for the check or the recipe
//! that names it in `reads`. No change of Git's shows an edit of it, and a command that names it is
//! not enough: the command may be what writes it.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};

#[test]
fn an_edit_of_an_ignored_file_in_reads_brings_its_check_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             word: { type: test, run: [grep, -qx, ok, made/word], reads: [made/word] }\n  \
             recipe: { type: test, run: [grep, -qx, ok, out/copy], reads: [], recipes: [gen] }\n",
        ),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, -c, 'mkdir -p out && cp made/data out/copy']\n\
             reads: [made/data]\nwrites: [out/copy]\n",
        ),
        (".gitignore", "made\nout\n"),
        ("api/code", "1"),
        ("made/word", "ok\n"),
        ("made/data", "ok\n"),
    ]);
    each_edit_is_seen(
        &project,
        &[
            ("a file of a check", "made/word", "bad\n", &["api.word"]),
            ("a file of a recipe", "made/data", "bad\n", &["api.recipe"]),
        ],
    );
}
