use super::super::{MigrateOptions, migrate_global, migrate_project};
use super::{To, rewritten};
use crate::config::load::{Find, LoadOptions, load};
use std::fs;
use std::path::Path;

const MAIN: &str = "[general]\nid = \"p\"\n";
const PYTEST: &str = "[target.t]\nrunner = \"pytest\"\n";
const COMMAND: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

/// A project of today's layout with these files, and its texts after a migration.
fn migrated(files: &[(&str, &str)]) -> Vec<String> {
    let dir = project(files);
    run(dir.path());
    let texts = texts(dir.path(), files);
    assert!(!run(dir.path()), "a second migration changes nothing");
    let read = LoadOptions::files_only(Find::Upward(dir.path().into()));
    let loaded = load(&read).unwrap_or_else(|faults| panic!("{texts:?}: {faults:#?}"));
    assert_eq!(loaded.warnings, [], "{texts:?}");
    texts
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp");
    fs::create_dir_all(dir.path().join(".fastgate/boundaries")).expect("folder");
    for (file, text) in files {
        fs::write(dir.path().join(file), text).expect("write");
    }
    dir
}

fn run(root: &Path) -> bool {
    let which = Find::Upward(root.into());
    let report = migrate_project(&which, None, None, MigrateOptions::default());
    report
        .unwrap_or_else(|why| panic!("{why:#?}"))
        .has_changes()
}

fn texts(root: &Path, files: &[(&str, &str)]) -> Vec<String> {
    let read = |(file, _): &(&str, &str)| fs::read_to_string(root.join(file)).expect("read");
    files.iter().map(read).collect()
}

/// The boundary file of one target after a migration.
fn area(text: &str) -> String {
    let text = format!("paths = [\"api/**\"]\n{text}");
    let files = [("fastgate.toml", MAIN), (AREA, &text)];
    let new = migrated(&files).remove(1);
    new.strip_prefix("paths = [\"api/**\"]\n")
        .expect("kept")
        .to_owned()
}

const AREA: &str = ".fastgate/boundaries/api.toml";

#[test]
fn a_number_leaves_a_word_only_where_the_word_says_something() {
    for (target, number, left) in [
        (PYTEST, "threads = 8\n", ""),
        (PYTEST, "threads = 1\n", "parallel = false\n"),
        (COMMAND, "threads = 8\n", "parallel = true\n"),
        (COMMAND, "threads = 1\n", ""),
    ] {
        let new = area(&format!("{target}{number}"));
        assert_eq!(new, format!("{target}{left}"), "{number}");
    }
    let each = "[target.t]\nrunner = \"command\"\n\
                per-file = { files = [\"*.ts\"], command = [\"bun\", \"{file}\"] }\n";
    let new = area(&format!("{each}threads = 4\n"));
    assert_eq!(
        new, each,
        "the files of such a command run side by side anyway"
    );
}

/// Without its number a target takes the word of its boundary or of a wide table, so a number that
/// stood against one of them stays as a word.
/// A suite's service may have had room for that many workers only, so the migration names the suite.
#[test]
fn a_test_target_that_loses_a_limit_above_one_is_named() {
    let suite = |more: &str| format!("paths = [\"api/**\"]\n{more}");
    let own = suite("[target.t]\nrunner = \"pytest\"\nthreads = 8\n");
    let files = "[target.t]\nrunner = \"command\"\nthreads = 8\n\
                 per-file = { command = [\"true\", \"{file}\"], files = [\"*.x\"] }\n";
    let wide = |table: &str, number: u32| format!("{MAIN}[{table}]\nthreads = {number}\n");
    for (main, area, named) in [
        (MAIN, own.as_str(), true),
        (MAIN, &suite(files), true),
        (MAIN, &format!("threads = 8\n{}", suite(PYTEST)), true),
        (&wide("python.test", 4), &suite(PYTEST), true),
        (&wide("rust.test", 4), &suite(PYTEST), false),
        (&wide("python.lint", 4), &suite(PYTEST), false),
        (
            &wide("test", 4),
            &suite(&format!("{PYTEST}threads = 1\n")),
            false,
        ),
        (MAIN, &suite(&format!("{PYTEST}threads = 1\n")), false),
        (MAIN, &suite(&format!("{COMMAND}threads = 8\n")), false),
        (MAIN, &suite(PYTEST), false),
    ] {
        let dir = project(&[("fastgate.toml", main), (AREA, area)]);
        let which = Find::Upward(dir.path().into());
        let report = migrate_project(&which, None, None, MigrateOptions::default());
        let report = report.unwrap_or_else(|why| panic!("{why:#?}"));
        let wanted: &[&str] = if named { &["t"] } else { &[] };
        assert_eq!(report.unbounded_targets, wanted, "{main}{area}");
    }
}

#[test]
fn a_word_stays_where_a_wider_one_says_otherwise() {
    let two = format!("threads = 1\n\n{PYTEST}threads = 8\n\n[target.b]\nrunner = \"bun\"\n");
    let new = two.replace("threads = 1", "parallel = false");
    assert_eq!(area(&two), new.replace("threads = 8", "parallel = true"));

    let command = "[target.b]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    let shared = format!("threads = 4\n\n{PYTEST}\n{command}");
    assert_eq!(
        area(&shared),
        shared.replace("threads = 4", "parallel = true")
    );
    let own = format!("threads = 4\n\n{PYTEST}\n{command}threads = 1\n");
    let said = own.replace("threads = 4\n", "");
    let said = said.replace("threads = 1", "parallel = false");
    assert_eq!(
        area(&own),
        said,
        "the boundary's number would have reached it"
    );

    let main = format!("{MAIN}\n[test]\nthreads = 1\n\n[python.test]\nthreads = 3\n");
    let boundary = format!("paths = [\"api/**\"]\n{PYTEST}threads = 8\n");
    let new = migrated(&[("fastgate.toml", &main), (AREA, &boundary)]);
    let words = "[test]\nparallel = false\n\n[python.test]\nparallel = true\n";
    assert_eq!(new[0], format!("{MAIN}\n{words}"));
    assert_eq!(new[1], boundary.replace("threads = 8", "parallel = true"));
}

/// A command that names the variable takes several threads by itself, so only one thread is said.
#[test]
fn a_command_that_names_its_threads_keeps_the_word_only_for_one() {
    let command = |rest: &str| format!("[target.t]\nrunner = \"command\"\n{rest}\n");
    let named = "N = \"$FASTGATE_LEASE_THREADS\"";
    let env = format!("command = [\"make\"]\nenv = {{ {named} }}");
    let wrap = "command = [\"make\"]\nwrap = [\"sh\", \"-c\", \"exec x $FASTGATE_LEASE_THREADS\"]";
    let shell = "command = [\"sh\", \"-c\", \"make -j$FASTGATE_LEASE_THREADS\"]";
    for rest in [&*env, wrap, shell] {
        let reads = command(rest);
        let new = |number: u32| area(&format!("{reads}threads = {number}\n"));
        assert_eq!(new(1), format!("{reads}parallel = false\n"));
        assert_eq!(new(6), reads);
    }

    // It takes each variable of the boundary that it does not set itself.
    let make = "command = [\"make\"]";
    for (own, said) in [("M = \"1\"", ""), ("N = \"2\"", "parallel = true\n")] {
        let head = format!("env = {{ {named} }}\n\n");
        let reads = command(&format!("{make}\nenv = {{ {own} }}"));
        let new = area(&format!("{head}{reads}threads = 6\n"));
        assert_eq!(new, format!("{head}{reads}{said}"));
    }

    // The boundary's word reaches the command that names nothing.
    let plain = "[target.b]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    let both = |head: &str| format!("{head}{}\n{plain}", command(shell));
    assert_eq!(area(&both("threads = 6\n\n")), both("parallel = true\n\n"));
    assert_eq!(area(&both("threads = 1\n\n")), both("parallel = false\n\n"));
}

#[test]
fn an_own_settings_file_keeps_what_it_changes() {
    let area = format!("paths = [\"api/**\"]\n{PYTEST}threads = 1\n");
    let own = "# mine\n[target.t]\nthreads = 6 # my machine\n\n[lint]\nthreads = 2\n";
    let files = [
        ("fastgate.toml", MAIN),
        (AREA, &area),
        ("fastgate.local.toml", own),
    ];
    let new = migrated(&files);
    assert_eq!(new[1], area.replace("threads = 1", "parallel = false"));
    let kept = "# mine\n[target.t]\nparallel = true # my machine\n";
    assert_eq!(new[2], kept);
}

/// The step works on what the others leave, so an old layout needs one migration and not two.
#[test]
fn an_old_layout_moves_and_loses_its_numbers_at_once() {
    let old = "[testing]\nthreads = 4\n\n[boundary.api]\npaths = [\"api/**\"]\n\
               [target.t]\nboundary = \"api\"\nrunner = \"command\"\ncommand = [\"true\"]\nthreads = 2\n";
    let dir = project(&[("fastgate.toml", old)]);
    assert!(run(dir.path()));
    let new = texts(dir.path(), &[("fastgate.toml", ""), (AREA, "")]);
    assert!(!new.concat().contains("threads"), "{new:?}");
    assert!(new[1].contains("parallel = true"), "{new:?}");
    assert!(!run(dir.path()), "{new:?}");
}

#[test]
fn a_number_that_is_none_and_a_pair_that_differs_are_left_to_their_reader() {
    let bad = format!("paths = [\"api/**\"]\n{PYTEST}threads = 0\n");
    let dir = project(&[("fastgate.toml", MAIN), (AREA, &bad)]);
    assert!(!run(dir.path()));
    let twice = format!("paths = [\"api/**\"]\n{PYTEST}threads = 4\nparallel = false\n");
    let dir = project(&[("fastgate.toml", MAIN), (AREA, &twice)]);
    let which = Find::Upward(dir.path().into());
    let why = migrate_project(&which, None, None, MigrateOptions::default()).expect_err("differ");
    assert!(
        why[0].cause.contains("the two differ; keep one"),
        "{}",
        why[0].cause
    );
    assert_eq!(texts(dir.path(), &[(AREA, "")]), [twice.as_str()]);
    let same = twice.replace("parallel = false", "parallel = true");
    fs::write(dir.path().join(AREA), &same).expect("write");
    assert!(run(dir.path()));
    assert_eq!(
        texts(dir.path(), &[(AREA, "")]),
        [same.replace("threads = 4\n", "")]
    );
}

#[test]
fn the_machines_file_and_the_json_beside_a_project_are_told_apart() {
    let home = tempfile::tempdir().expect("temp");
    let file = home.path().join("fastgate.toml");
    fs::write(&file, "[test]\nthreads = 4\n\n[lint]\nthreads = 1\n").expect("write");
    let report = migrate_global(home.path(), MigrateOptions::default()).expect("global");
    assert_eq!(report.files.len(), 1);
    assert_eq!(
        fs::read_to_string(&file).expect("read"),
        "[lint]\nparallel = false\n"
    );

    let extra = r#"{"target": {"t": {"threads": 2}}}"#;
    let dir = project(&[("fastgate.toml", MAIN), ("fastgate.extra.json", extra)]);
    let which = Find::Upward(dir.path().into());
    let report = migrate_project(&which, None, None, MigrateOptions::default()).expect("runs");
    let told: Vec<_> = report.extra_json_old_keys.iter().collect();
    assert_eq!(told.len(), 1);
    assert_eq!(
        (&*told[0].old_key, told[0].new_key.as_deref()),
        ("target.t.threads", Some("target.t.parallel"))
    );
}

/// A key that goes leaves its comments, its neighbours and the spelling of the file.
#[test]
fn a_key_that_goes_takes_only_its_own_line() {
    for (text, path, left) in [
        (
            "[a]\n# why\nx = 1 # one\ny = 2\n",
            "a.x",
            "[a]\n# why\n# one\ny = 2\n",
        ),
        ("[a]\r\nx = 1\r\ny = 2\r\n", "a.x", "[a]\r\ny = 2\r\n"),
        (
            "z = 1\n\n[a]\nx = 1\n\n[b]\ny = 2\n",
            "a.x",
            "z = 1\n\n[b]\ny = 2\n",
        ),
        ("z = 1\n\n[a]\nx = 1\n", "a.x", "z = 1\n"),
        ("[a]\nx = 1\n", "a.x", ""),
        ("# of a\n[a]\nx = 1\n", "a.x", "# of a\n[a]\n"),
        ("[a] # of a\nx = 1\n", "a.x", "[a] # of a\n"),
        ("[a]\nx = 1\n# of a\n[b]\n", "a.x", "[a]\n# of a\n[b]\n"),
        ("a.x = 1\na.y = 2\n", "a.x", "a.y = 2\n"),
        ("a = { x = 1, y = 2 } # a\n", "a.x", "a = { y = 2 } # a\n"),
        ("a = { y = 2, x = 1 } # a\n", "a.x", "a = { y = 2 } # a\n"),
        ("a = { x = 1 } # a\nz = 1\n", "a.x", "# a\nz = 1\n"),
        ("[b]\na = { x = 1 }\nz = 1\n", "b.a.x", "[b]\nz = 1\n"),
    ] {
        let path: Vec<&str> = path.split('.').collect();
        assert_eq!(
            rewritten(text, &path, &To::Gone).as_deref(),
            Ok(left),
            "{text}"
        );
    }
    let set = To::Set {
        name: "y",
        value: "true",
    };
    let new = rewritten("a = { x = 1 } # a\n", &["a", "x"], &set);
    assert_eq!(new.as_deref(), Ok("a = { y = true } # a\n"));
    assert!(rewritten("a = 1\n", &["b"], &To::Gone).is_err());
}

/// Nothing took the place of the share, so its table goes whole, in each form that TOML allows. A
/// comment may speak of something else, so it stays.
#[test]
fn the_old_share_goes_with_its_header() {
    let area = format!("paths = [\"api/**\"]\n{PYTEST}");
    for (text, left) in [
        ("[share]\ncpu = \"4\"\nmemory = \"8GiB\"\n", ""),
        (
            "[test]\nbudget = \"5s\"\n\n[share]\ncpu = \"4\"\n",
            "[test]\nbudget = \"5s\"\n",
        ),
        (
            "[share]\ncpu = \"4\"\n\n[test]\nbudget = \"5s\"\n",
            "[test]\nbudget = \"5s\"\n",
        ),
        (
            "# half of it\n[share] # why\ncpu = \"4\" # four\n\n[test]\nbudget = \"5s\"\n",
            "# half of it\n# why\n# four\n\n[test]\nbudget = \"5s\"\n",
        ),
        ("[share]\n", ""),
        ("share.cpu = \"4\"\nshare.memory = \"1GiB\"\n", ""),
        (
            "share = { cpu = \"4\", memory = \"1GiB\" }\ntest.budget = \"5s\"\n",
            "test.budget = \"5s\"\n",
        ),
    ] {
        let files = [
            ("fastgate.toml", MAIN),
            ("fastgate.local.toml", text),
            (AREA, &area),
        ];
        assert_eq!(migrated(&files)[..2], [MAIN, left], "{text}");
    }
    let text = format!("{MAIN}\n[share]\ncpu = \"4\"\n");
    assert_eq!(
        migrated(&[("fastgate.toml", &text), (AREA, &area)])[0],
        MAIN
    );

    // The machine's own file loses it too. The JSON beside a project is changed by hand.
    let home = tempfile::tempdir().expect("temp");
    let file = home.path().join("fastgate.toml");
    fs::write(&file, "[share]\ncpu = \"4\"\n\n[reserve]\ncpu = \"2\"\n").expect("write");
    migrate_global(home.path(), MigrateOptions::default()).expect("global");
    let left = fs::read_to_string(&file).expect("read");
    assert_eq!(left, "[reserve]\ncpu = \"2\"\n");
    let extra = r#"{"share": {"cpu": "4"}}"#;
    let dir = project(&[
        ("fastgate.toml", MAIN),
        ("fastgate.extra.json", extra),
        (AREA, &area),
    ]);
    let which = Find::Upward(dir.path().into());
    let report = migrate_project(&which, None, None, MigrateOptions::default()).expect("runs");
    let [told] = report.extra_json_old_keys.as_slice() else {
        panic!("one old key: {:?}", report.extra_json_old_keys);
    };
    assert_eq!((&*told.old_key, &told.new_key), ("share", &None));
}
