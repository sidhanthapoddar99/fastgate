//! A command makes or changes files that Git ignores while another one behind the same steps waits for
//! its turn. Only what a step names stops the other one.
use super::*;

/// The commands `a` and `b` behind one step with the further lines `rules`. The machine has room for
/// one of them at a time, and each runs `check`.
fn two(rules: &str, check: &str) -> Sample {
    let s = Sample::new();
    let mut text = format!(
        "[machine]\ncpu='1'\nmemory='2GiB'\n[boundary.all]\npaths=['**']\n\
         [step.stage]\ncommand=['sh','prepare']\n{rules}\n"
    );
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nboundary='all'\nrunner='command'\ncommand=['sh','check','{name}']\n\
             needs=['stage']\nthreads=1\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write("seed", "good");
    s.write("prepare", "cp seed \"$FASTGATE_RUN_DIR/copy\"\n");
    s.write(
        "check",
        &format!("echo \"$1\" >> .git/order\n{check}\ntest \"$(cat \"$FASTGATE_RUN_DIR/copy\")\" = good\n"),
    );
    s.write(".gitignore", "/made/\n/dist/\nnode_modules/\n");
    common::commit(s.dir.path(), "two commands behind a step");
    s
}

/// One run, and the command that it started last.
fn ran(s: &Sample, exit: i32) -> (Value, String) {
    let order = s.dir.path().join(".git/order");
    let _ = std::fs::remove_file(&order);
    let args = ["run", "--cache", "--no-fail-fast"];
    let (doc, out) = s.json_env(&args, &[common::FIXED_QUEUE]);
    assert_eq!(code(&out), exit, "{doc}");
    let order = std::fs::read_to_string(order).unwrap_or_default();
    let first = order.lines().next().unwrap_or_default();
    (doc, if first == "a" { "b" } else { "a" }.to_owned())
}

/// Why `target` keeps no pass, as the run says it and `fastgate why` after it.
fn no_pass(s: &Sample, doc: &Value, target: &str) -> String {
    let why = common::target(doc, target)["cache"]["why"].clone();
    let (told, _) = s.json(&["why", target]);
    assert_eq!(told["explanation"]["cache"]["why"], why, "{told}");
    why.as_str().unwrap_or_default().to_owned()
}

fn warned(doc: &Value) -> usize {
    let said = doc["diagnostics"].as_array().unwrap().iter();
    said.filter(|said| said["code"] == "FG6046").count()
}

const NAMES: &str = "inputs=['seed','prepare']";

#[test]
fn what_a_command_makes_costs_nothing_behind_a_step_that_names_what_it_reads() {
    let s = two(
        NAMES,
        "mkdir -p made && test -e \"made/$1\" || echo \"$1\" > \"made/$1\"",
    );
    let (doc, last) = ran(&s, 0);
    let why = no_pass(&s, &doc, &last);
    assert!(!why.contains("after the steps"), "{why}");
    assert_eq!(warned(&doc), 0, "{doc}");
    ran(&s, 0);
    let (doc, _) = ran(&s, 0);
    for name in ["a", "b"] {
        let cache = &common::target(&doc, name)["cache"];
        assert_eq!(cache["state"], "reused", "{cache}");
    }
}

/// The step could have looked for the file, but nothing was there for it to read. A name that is new
/// each time costs the pass each time, so the second run in a row says so aloud.
#[test]
fn a_new_file_costs_the_pass_behind_a_step_that_names_nothing() {
    let slow = "if test \"$1\" = a; then sleep 0.3; fi";
    let s = two(
        "",
        &format!("mkdir -p made && : > \"made/$(date +%s%N).$1\"\n{slow}"),
    );
    let mut before = String::new();
    for run in 1.. {
        let (doc, last) = ran(&s, 0);
        let why = no_pass(&s, &doc, &last);
        let new = why.starts_with("`made/") && why.contains(" may have looked for it");
        assert!(new, "{run}: {why}");
        assert!(why.contains(" to `.fastignore`"), "{run}: {why}");
        let again = last == before;
        assert_eq!(
            warned(&doc),
            usize::from(again),
            "{run}: {}",
            doc["diagnostics"]
        );
        if again {
            return;
        }
        assert!(run < 6, "no command came last twice in a row");
        before = last;
    }
}

#[test]
fn a_changed_file_costs_the_pass_behind_a_step_that_names_nothing() {
    let s = two("", "mkdir -p made && date +%s%N > made/now");
    ran(&s, 0);
    let (doc, last) = ran(&s, 0);
    let why = no_pass(&s, &doc, &last);
    assert!(why.contains("`made/now` changed after"), "{why}");
    assert_eq!(warned(&doc), 1, "{}", doc["diagnostics"]);
}

/// The step says what it reads and not what it makes, so it may have made the file.
#[test]
fn a_changed_file_costs_the_pass_behind_a_step_that_does_not_say_what_it_makes() {
    let check = "date +%s%N > made/now";
    let make = "cp seed \"$FASTGATE_RUN_DIR/copy\"\nmkdir -p made\necho made > made/now\n";
    for (rules, warnings) in [
        (NAMES.to_owned(), 1),
        (format!("{NAMES}\noutputs=['made/now']"), 0),
    ] {
        let s = two(&rules, check);
        s.write("prepare", make);
        common::commit(s.dir.path(), "a step that makes the file");
        let (doc, last) = ran(&s, 0);
        let why = no_pass(&s, &doc, &last);
        assert_eq!(why.contains("may have made it"), warnings == 1, "{why}");
        assert_eq!(warned(&doc), warnings, "{}", doc["diagnostics"]);
    }
}

#[test]
fn a_listed_file_a_named_one_and_a_package_still_stop_the_next_command() {
    let lock = "mkdir -p node_modules/p && date +%s%N > made/now && \
                echo \"{\\\"name\\\":\\\"p\\\",\\\"version\\\":\\\"1.0.$(cat made/now)\\\"}\" > node_modules/p/package.json";
    let named = "inputs=['seed','prepare','made/named']";
    for (rules, check, path) in [
        (NAMES, "date +%s%N > listed", "listed"),
        ("", "date +%s%N > listed", "listed"),
        // Something else moved that stops nobody.
        (
            NAMES,
            "date +%s%N > listed && mkdir made/new && date > made/new/one",
            "listed",
        ),
        (named, "date +%s%N > made/named", "made/named"),
        (NAMES, lock, "node_modules/p"),
    ] {
        let s = two(rules, check);
        s.write("listed", "one");
        common::commit(s.dir.path(), "a listed file");
        s.write("made/named", "one");
        let package = r#"{"name":"p","version":"1.0.0"}"#;
        s.write("node_modules/p/package.json", package);
        let (doc, last) = ran(&s, 3);
        let note = &common::target(&doc, &last)["cache"]["preparation"];
        assert_eq!(note["outcome"], "blocked", "{path}: {note}");
        let paths = note["paths"].as_array().unwrap();
        assert_eq!(paths.len(), 1, "{path}: {note}");
        assert!(
            paths[0].as_str().unwrap().starts_with(path),
            "{path}: {note}"
        );
        assert!(!note.to_string().contains("made/new"), "{note}");
        assert!(doc["diagnostics"].to_string().contains("FG6025"), "{doc}");
    }
}

/// The step clears its folder and makes it again, as most bundlers do, and each command makes a file
/// beside that folder which nobody names.
#[test]
fn a_step_that_clears_its_folder_and_a_command_that_makes_a_file_beside_it_keep_the_pass() {
    let check = "mkdir -p made && file=\"made/$1-$(cat dist/one)\" && \
                 if ! test -e \"$file\"; then echo new > \"$file\"; fi";
    let s = two(&format!("{NAMES}\noutputs=['dist/**']"), check);
    let make = "rm -rf dist\nmkdir dist\ncp seed dist/one\n";
    s.write(
        "prepare",
        &format!("{make}echo good > \"$FASTGATE_RUN_DIR/copy\"\n"),
    );
    common::commit(s.dir.path(), "a step that clears its folder");
    for text in ["one", "two", "three"] {
        s.write("seed", text);
        let mut last = 0;
        for run in 1..=3 {
            let (doc, _) = ran(&s, 0);
            assert_eq!(warned(&doc), 0, "{text} {run}: {}", doc["diagnostics"]);
            let caches = ["a", "b"].map(|name| common::target(&doc, name)["cache"].clone());
            for cache in &caches {
                let why = cache["why"].as_str().unwrap_or_default();
                assert!(!why.contains("after the steps"), "{text} {run}: {why}");
            }
            last = caches
                .iter()
                .filter(|cache| cache["state"] == "reused")
                .count();
        }
        assert_eq!(last, 2, "{text}: the files that they made are there now");
    }
}
