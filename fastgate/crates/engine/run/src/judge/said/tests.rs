use super::*;
use fastgate_diag::Diagnostic;

/// A project with these files, each empty.
fn project(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    for file in files {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, "").expect("a file");
    }
    dir
}

fn shown(place: Option<Location>) -> String {
    let Some(place) = place else {
        return String::new();
    };
    let numbers = [place.line, place.column].into_iter().flatten();
    let numbers: String = numbers.map(|number| format!(":{number}")).collect();
    format!("{}{numbers}", place.file.display())
}

#[test]
fn a_place_is_a_file_that_the_project_has() {
    let dir = project(&[
        "src/price.js",
        "src/price.py",
        "tests/test_price.py",
        "store/store.go",
        "store/store_test.go",
        "node_modules/t/run.js",
        ".venv/lib/site-packages/_pytest/python.py",
    ]);
    let root = dir.path();
    std::fs::write(root.join("go.mod"), "module example.com/shop\n").expect("go.mod");
    let at = Folders { root, cwd: root };
    for (text, want) in [
        // Babel, in the words of Jest.
        (
            "SyntaxError: ROOT/src/price.js: Unexpected token (2:46)",
            "src/price.js:2:46",
        ),
        (
            "Error: no\n    at run (ROOT/node_modules/t/run.js:9:1)\n    at total (file://ROOT/src/price.js:6:9)",
            "src/price.js:6:9",
        ),
        // The deepest call comes last in Python.
        (
            ".venv/lib/site-packages/_pytest/python.py:528: in load\ntests/test_price.py:1: in <module>\n    from price import x\nE     File \"ROOT/src/price.py\", line 5\nE       def f((:",
            "src/price.py:5",
        ),
        // A log line that a Python test printed is no call.
        (
            "tests/test_price.py:12: AssertionError\nWARNING  root:src/price.py:4 low",
            "tests/test_price.py:12",
        ),
        // Go names the file alone, except in the calls of a panic.
        (
            "    store_test.go:11: total = 770, want 660",
            "store/store_test.go:11",
        ),
        (
            "panic: nil map\n\t/usr/lib/go/src/runtime/panic.go:860 +0x13a\n\tROOT/store/store.go:17 +0x1d",
            "store/store.go:17",
        ),
        // The same with its paths trimmed.
        (
            "\truntime/panic.go:860 +0x13a\n\texample.com/shop/store/store.go:17 +0x1d",
            "store/store.go:17",
        ),
        ("at 12:30:01 on localhost:8080 in gone.js:1:2", ""),
    ] {
        let text = text.replace("ROOT", &root.display().to_string());
        let place = at.place(&text, Some("example.com/shop/store"));
        assert_eq!(shown(place), want, "{text}");
    }
}

#[test]
fn a_go_file_is_in_the_folder_of_its_package() {
    let dir = project(&["a_test.go", "store/a_test.go", "go.mod"]);
    let root = dir.path();
    let at = Folders { root, cwd: root };
    let place = |package| shown(at.place("a_test.go:3: no", Some(package)));
    assert_eq!(place("example.com/shop/store"), "", "no module says where");
    std::fs::write(root.join("go.mod"), "module example.com/shop\n\ngo 1.24\n").expect("go.mod");
    assert_eq!(place("example.com/shop/store"), "store/a_test.go:3");
    assert_eq!(place("example.com/shop"), "a_test.go:3");
    assert_eq!(place("part::example.com/shop/store"), "store/a_test.go:3");
    assert_eq!(place("example.com/shopping/store"), "");
}

#[test]
fn a_tool_that_ended_early_says_why() {
    let dir = project(&["vitest.config.ts"]);
    let root = dir.path();
    let at = Folders { root, cwd: root };
    let shim = "$ go\nerror: of an earlier tool\nexit Some(0) after 0.1s\n$ go\nmise ERROR No version is set for shim: go\nSet a global default version\nexit Some(1) after 0.1s";
    let cargo = "$ cargo\nerror: package ID specification `kart` did not match any packages\n\nhelp: a package with a similar name exists: `cart`";
    let vitest = "$ node\nfailed to load config\n[PARSE_ERROR] Error: Unexpected token\n   ╭─[ vitest.config.ts:3:1 ]";
    let build = "$ node\nError: Build failed with 1 error:\n\n[PARSE_ERROR] Expected `}`\n   ╭─[ vitest.config.ts:1:284 ]";
    let node = "$ node\nvitest.config.ts:2\n\n\nSyntaxError: Unexpected end of input\n    at wrapSafe (node:internal/loader:1861:18)";
    for (log, text, place) in [
        (
            build,
            "Error: Build failed with 1 error: [PARSE_ERROR] Expected `}`",
            "vitest.config.ts:1:284",
        ),
        (
            node,
            "SyntaxError: Unexpected end of input",
            "vitest.config.ts:2",
        ),
        (shim, "mise ERROR No version is set for shim: go", ""),
        (
            cargo,
            "error: package ID specification `kart` did not match any packages (help: a package with a similar name exists: `cart`)",
            "",
        ),
        (
            vitest,
            "[PARSE_ERROR] Error: Unexpected token",
            "vitest.config.ts:3:1",
        ),
    ] {
        let why = ended(log, at, Reached::Tests).expect("a reason");
        assert_eq!(
            (why.text.as_str(), shown(why.place).as_str()),
            (text, place)
        );
    }
    let quiet = "$ bun\none\ntwo\n\nthree\nfour\nexit Some(1) after 0.1s";
    assert_eq!(ended(quiet, at, Reached::Nothing), None);
    let last = ended(quiet, at, Reached::Tests).expect("its last lines");
    assert_eq!(last.text, "two three four");
    // A case that passed can print an error.
    let covered = "$ node\nerror: as the test wants\n1 passed\nToo few lines are covered";
    let last = ended(covered, at, Reached::Cases).expect("its last lines");
    assert!(last.text.ends_with("1 passed Too few lines are covered"));
}

#[test]
fn only_the_fault_of_the_tool_takes_its_words() {
    let dir = project(&["t.log"]);
    let (root, log) = (dir.path(), dir.path().join("t.log"));
    let at = Folders { root, cwd: root };
    let tell = |exit: &str, code, reached| {
        std::fs::write(&log, format!("$ go\nerror: no\nexit {exit} after 0.1s\n")).expect("log");
        let mut faults = [Diagnostic::error(code, "stopped")];
        explain(&mut faults, &log, reached, at);
        faults[0].cause.clone()
    };
    assert_eq!(
        tell("Some(1)", &code::EXIT_DISAGREES, Reached::Tests),
        "stopped: error: no"
    );
    assert_eq!(tell("Some(1)", &code::NOT_RUN, Reached::Tests), "stopped");
    assert_eq!(
        tell("Some(1)", &code::CANNOT_START, Reached::Nothing),
        "stopped: error: no"
    );
    // A tool that worked is not why the tests never started.
    assert_eq!(
        tell("Some(0)", &code::CANNOT_START, Reached::Nothing),
        "stopped"
    );
}

#[test]
fn the_line_that_names_the_cause_comes_first() {
    for (text, first) in [
        (
            "ImportError while importing test module '/p/t.py'.\nHint: names\nTraceback:\nt.py:3: in <module>\n    from shop import x\nE   ImportError: cannot import name 'x'",
            "ImportError: cannot import name 'x'",
        ),
        (
            "t.py:1: in <module>\n    import shop\nE     File \"/p/shop.py\", line 5\nE       def f((:\nE   SyntaxError: never closed",
            "SyntaxError: never closed",
        ),
        (
            "Jest encountered an unexpected token\nadvice\n    SyntaxError: /p/a.js: Unexpected token (2:46)",
            "    SyntaxError: /p/a.js: Unexpected token (2:46)",
        ),
        (
            "Error: refused\n    SyntaxError: in its words",
            "Error: refused",
        ),
        ("assert 1 == 2\nE   assert", "assert 1 == 2"),
    ] {
        assert_eq!(lead(text.lines().collect())[0], first, "{text}");
    }
    assert_eq!(lead(Vec::new()), Vec::<&str>::new());
}
