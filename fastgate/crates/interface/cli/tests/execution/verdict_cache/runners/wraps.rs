//! What a `wrap` sets or finds counts for the pass of the check under it, and is written nowhere.

use super::*;
use crate::common::target;

/// The command, and a command for each file: each starts under a `wrap` whose settings no key can
/// see.
#[test]
fn another_value_that_a_wrap_sets_misses() {
    let manager = Manager::new("FLAVOUR=one");
    let wrap = under(&manager);
    for config in [format!("{COMMAND}{wrap}"), format!("{PER_FILE}{wrap}")] {
        manager.sets("FLAVOUR=one");
        let project = Project::new(&config);
        project.0.git(&["add", "."]);
        project.prime();
        let before = project.ran("t");
        manager.sets("FLAVOUR=two");
        let report = project.run(0);
        assert!(
            target(&report, CHECK)["cache"]["why"]
                .as_str()
                .unwrap()
                .contains("variables that its `wrap` sets"),
            "{report}"
        );
        assert_eq!(project.ran("t"), 2 * before, "{config}\n{report}");
    }
}

/// The program that starts is the one that the `wrap` finds, not one of the same name on the search
/// path outside it.
#[test]
fn another_program_first_on_the_search_path_of_the_wrap_misses() {
    let manager = Manager::new("");
    let [first, second] = ["first", "second"].map(|name| manager.dir().join(name));
    let tool = |folder: &Path, note: &str| {
        let text = format!("#!/bin/sh\n# {note}\necho run >> .git/ran-$1\n");
        write_script(&folder.join("fixture-tool"), &text);
    };
    for folder in [&first, &second] {
        fs::create_dir(folder).unwrap();
    }
    tool(&second, "old");
    let path = format!("PATH={}:{}:$PATH", first.display(), second.display());
    manager.sets(&path);
    let command = COMMAND.replace("[sh, note, t]", "[fixture-tool, t]");
    let project = Project::new(&format!("{command}{}", under(&manager)));
    project.run(0);
    assert_reused(&project.run(0), &[CHECK]);
    tool(&first, "new");
    project.run(0);
    assert_eq!(project.ran("t"), 2);
}

/// A `wrap` that sets another value at each start keeps its passes, because such a value counts by
/// its name. An unchanged run starts it twice: to look, and to look again before it says so.
#[test]
fn a_value_that_moves_at_each_start_of_the_wrap_keeps_the_pass() {
    let manager = Manager::new("MOVES=$$\nPATH=$PATH:/opt/other");
    let project = Project::new(&format!("{COMMAND}{}", under(&manager)));
    project.run(0);
    manager.starts();
    assert_reused(&project.run(0), &[CHECK]);
    assert_eq!(manager.starts(), 3, "one more tells that the value moves");
    manager.sets("PATH=$PATH:/opt/other");
    project.run(0);
    assert_eq!(project.ran("t"), 2, "a variable less");
    manager.starts();
    assert_reused(&project.run(0), &[CHECK]);
    assert_eq!(manager.starts(), 2);
}

/// A `wrap` that sets the umask or adds an argument keeps its passes until it does another thing.
#[test]
fn another_umask_or_argument_of_a_wrap_misses() {
    let manager = Manager::new("umask 077");
    let project = Project::new(&two(&under(&manager)));
    let run = || {
        let args = ["run", "--cache", "--json", BOTH[0], BOTH[1]];
        assert_json_exit(&project.0.invoke(&args, "one"), 0)
    };
    run();
    assert_reused(&run(), &BOTH);
    for (at, vars) in ["umask 027", "set -- \"$@\" one", "set -- \"$@\" two"]
        .iter()
        .enumerate()
    {
        manager.sets(vars);
        let report = run();
        let ran = ["t", "u"].map(|name| project.ran(name));
        assert_eq!(ran, [at + 2; 2], "{vars}\n{report}");
        assert_reused(&run(), &BOTH);
    }
}

/// The `wrap` leads to a place whose files the key does not read. Both targets run and are judged,
/// neither keeps a pass, and one warning says what to do.
#[test]
fn a_wrap_that_leads_to_another_folder_keeps_no_pass_and_is_named_once() {
    let config = two("    wrap: [env, -C, files]\n").replace("[sh, note, ", "['true', ");
    let project = Project::new(&config);
    for _ in 0..2 {
        let args = ["run", "--cache", "--json", BOTH[0], BOTH[1]];
        let report = assert_json_exit(&project.0.invoke(&args, "one"), 0);
        let told = report["diagnostics"].as_array().expect("diagnostics");
        let told: Vec<_> = told.iter().filter(|it| it["code"] == "FG4026").collect();
        assert_eq!(told.len(), 1, "{report}");
        let cause = told[0]["cause"].as_str().expect("a cause");
        assert!(cause.contains("in another folder"), "{cause}");
        assert!(cause.contains("name that folder with `root`"), "{cause}");
        for name in BOTH {
            assert!(target(&report, name)["reused"].is_null(), "{report}");
        }
    }
}

/// What a `wrap` sets can be a credential. No file of fastgate and no word of it holds one: not the
/// report, the store, the log or the terminal, also when the `wrap` fails after it.
#[test]
fn no_value_that_a_wrap_sets_is_written_anywhere() {
    const SECRETS: [&str; 2] = ["made-up-pa55word-1", "made-up-value-2"];
    let [token, plain] = SECRETS;
    let vars = format!("API_TOKEN={token}\nPLAIN={plain}");
    let manager = Manager::new(&vars);
    let project = Project::new(&format!("{COMMAND}{}", under(&manager)));
    let hold = |out: &[u8]| {
        let text = String::from_utf8_lossy(out).into_owned();
        let shown = SECRETS.iter().any(|secret| text.contains(secret));
        assert!(!shown, "{text}");
    };
    let says = |args: &[&str]| {
        let out = project.0.invoke(args, "one");
        hold(&out.stdout);
        hold(&out.stderr);
        String::from_utf8_lossy(&out.stdout).contains("FG4026")
    };
    let run = |args: &[&str]| says(&[&["run", "--cache", CHECK], args].concat());
    run(&[]);
    run(&["--json"]);
    manager.sets(&format!("{vars}\nOTHER={token}"));
    run(&["--why"]);
    says(&["why", CHECK]);
    says(&["last", "--json"]);
    // It prints each value and starts nothing, first loudly and then as an answer.
    let loud = "echo \"+ PLAIN=$PLAIN\" >&2; echo \"for $API_TOKEN\" >&2; exit 1";
    let garbled = "echo \"fastgate-inside:$PLAIN\"";
    for ends in [loud, garbled] {
        manager.sets(&format!(
            "{vars}\ntest \"$1\" = sh || {{ {ends}; exit 0; }}"
        ));
        run(&[]);
        assert!(run(&["--json"]), "the question failed: {ends}");
    }
    let mut folders = vec![project.0.sample.home.path().to_owned()];
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).expect("a folder").flatten() {
            let kind = entry.file_type().expect("a kind");
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                read += 1;
                hold(&fs::read(entry.path()).expect("a file"));
            }
        }
    }
    assert!(read > 5, "{read} files");
}
