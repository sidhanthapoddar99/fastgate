//! A folder that a service makes new before its check starts. What the check reads there counts as it
//! does in a folder that was there before.
use super::*;

const CHECK: &str = "\
paths: [note, data/**]
custom:
  t:
    type: test
    run: [sh, note]
    reads: [note, data/**]
    env: { LOG: 'ROOT' }
    resources: [files.dump]
";
const SERVICE: &str = "\
services:
  dump:
    reads: [seed/**]
    env: { DUMP: word }
    run: [sh, seed/makes]
    cleanup: ['true']
    export: [DUMP]
";
/// The command that makes the file stands in a script, because a file that the service names counts
/// by itself.
const MAKES: &str =
    "mkdir -p data/dist\n[ -f data/dist/made ] || cp seed/input.txt data/dist/made\n";
const NOTE: &str = "echo \"test ran\" >> \"$LOG/log\"\ngrep -q good data/dist/made\n";
const RUN: &[&str] = &["run", "api.t", "--json"];

#[cfg(target_os = "linux")]
#[test]
fn a_file_in_a_folder_that_a_service_made_new_counts_once_a_check_read_it() {
    let files = [
        (".fastgate/boundaries/api.yaml", CHECK),
        (".fastgate/resources/files.yaml", SERVICE),
        (".gitignore", "/data/dist\n"),
        ("seed/input.txt", "good\n"),
        ("seed/makes", MAKES),
        ("note", NOTE),
    ];
    with_files(&files, |p, state, env| {
        passed(p, RUN, env);
        // The first run looked before the folder was there.
        passed(p, RUN, env);
        common::assert_reused(&passed(p, RUN, env), &["api.t"]);
        let ran = said(state, "test").len();
        common::write(p.dir.path(), "data/dist/made", "bad\n");
        let doc = failed(p, RUN, env);
        assert_eq!(said(state, "test").len(), ran + 1, "{doc:#}");
    });
}
