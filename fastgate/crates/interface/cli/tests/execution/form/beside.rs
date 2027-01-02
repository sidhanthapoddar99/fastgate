//! A check starts as soon as the recipes that it needs have ended, beside those that others need.

#[cfg(target_os = "linux")]
mod learned;

use super::Project;
use serde_json::Value;

/// Notes its start and its end.
const NOTE: &str = "echo \"start $1\" >> NOTES/log\necho \"end $1\" >> NOTES/log\n";
/// Makes a file of `seed`. `slow` first waits for the end of the checks that do not need it, and
/// `never` waits until somebody stops it.
const MAKE: &str = r#"
echo "make $1" >> NOTES/log
[ "$1" != bad ] || exit 1
[ "$1" != never ] || while :; do sleep 0.1; done
if [ "$1" = slow ] && [ -e NOTES/waits ]; then
    count=0
    until grep -q "end alone" NOTES/log && grep -q "end quick" NOTES/log; do
        count=$((count + 1))
        [ "$count" -lt 300 ] || exit 1
        sleep 0.1
    done
fi
mkdir -p gen
cut -c 1-3 tools/seed > "gen/$1"
echo "made $1" >> NOTES/log
"#;

fn recipe(name: &str, more: &str) -> String {
    format!(
        "run: [sh, tools/make, {name}]\nreads: [tools/make, tools/seed]\nwrites: [gen/{name}]\n{more}"
    )
}

fn check(name: &str, more: &str) -> String {
    format!(
        "paths: [data/{name}]\ncustom:\n  \
         run: {{ type: test, run: [sh, tools/note, {name}], reads: [tools/note{more} }}\n"
    )
}

/// A project of checks, each with the end of its line, and of recipes, each with more lines.
fn project(checks: &[(&str, &str)], recipes: &[(&str, &str)]) -> Project {
    let mut files = vec![
        ("tools/note".to_owned(), NOTE.to_owned()),
        ("tools/make".to_owned(), MAKE.to_owned()),
        ("tools/seed".to_owned(), "one\n".to_owned()),
        ("top".to_owned(), String::new()),
        (".gitignore".to_owned(), "gen\n".to_owned()),
        (
            ".fastgate/fastgate.yaml".to_owned(),
            "checks: { fail-fast: true }\n".to_owned(),
        ),
    ];
    for (name, more) in checks {
        files.push((format!("data/{name}"), String::new()));
        let path = format!(".fastgate/boundaries/{name}.yaml");
        files.push((path, check(name, more)));
    }
    for (name, more) in recipes {
        files.push((format!(".fastgate/recipes/{name}.yaml"), recipe(name, more)));
    }
    let files = files.iter().map(|(path, text)| (&**path, &**text));
    Project::new(&files.collect::<Vec<_>>())
}

/// Each check of the report with its state.
fn states(report: &Value) -> Vec<String> {
    let rows = report["targets"].as_array().into_iter().flatten();
    let state = |row: &Value| {
        let text = |at: &Value| at.as_str().unwrap_or("none").to_owned();
        let cache = text(&row["cache"]["state"]);
        format!("{} {} {cache}", text(&row["name"]), text(&row["status"]))
    };
    let mut all: Vec<_> = rows.map(state).collect();
    all.sort();
    all
}

#[test]
fn a_check_waits_for_no_recipe_but_its_own() {
    let checks = [
        ("alone", "]"),
        ("quick", "], recipes: [behind]"),
        ("reads", ", 'gen/*']"),
        ("slow", "], recipes: [slow]"),
        // The first run makes the folder `gen` beside the file `top`: beside that, no pass would count.
        ("top", ", top]"),
    ];
    let recipes = [
        ("first", ""),
        ("behind", "recipes: [first]\n"),
        ("slow", ""),
    ];
    let project = project(&checks, &recipes);
    let waits = project.notes.join("waits");
    std::fs::write(&waits, "").expect("a file");
    let (report, exit) = project.ask(&["run"]);
    let noted = project.noted();
    assert_eq!(exit, 0, "{noted:?} {report:#}");
    let at = |line: &str| {
        let place = noted.iter().position(|noted| noted == line);
        place.unwrap_or_else(|| panic!("no `{line}` in {noted:?}: {report:#}"))
    };
    for (one, other) in [
        ("end alone", "made slow"),
        ("end quick", "made slow"),
        ("made first", "make behind"),
        ("made behind", "start quick"),
        ("made slow", "start slow"),
        ("made slow", "start reads"),
        ("made slow", "start top"),
    ] {
        assert!(at(one) < at(other), "{one}, then {other}: {noted:?}");
    }
    // The recipes run again and make the same, so each check keeps its pass.
    std::fs::remove_file(waits).expect("removed");
    project.write("tools/seed", "one more\n");
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{report:#}");
    let mut noted = project.noted();
    noted.retain(|line| !line.starts_with("made"));
    noted.sort();
    assert_eq!(noted, ["make behind", "make first", "make slow"]);
    let kept =
        ["alone", "quick", "reads", "slow", "top"].map(|name| format!("{name}.run passed reused"));
    assert_eq!(states(&report), kept, "{report:#}");
}

#[test]
fn a_recipe_that_fails_holds_back_only_the_checks_that_need_it() {
    let project = project(
        &[
            ("alone", "]"),
            ("good", "], recipes: [good]"),
            ("wants", "], recipes: [behind]"),
        ],
        &[("bad", ""), ("behind", "recipes: [bad]\n"), ("good", "")],
    );
    let (report, exit) = project.ask(&["run", "--no-fail-fast"]);
    assert_eq!(exit, 3, "{report:#}");
    let noted = project.noted();
    let has = |line: &str| noted.iter().any(|noted| noted == line);
    assert!(has("end alone") && has("end good"), "{noted:?}");
    assert!(!has("start wants") && !has("make behind"), "{noted:?}");
}

/// The first red ends the run, and the recipe that still runs with it. Nobody waits for its limit.
#[test]
fn a_red_check_stops_the_recipe_that_another_check_waits_for() {
    let project = project(
        &[("red", "]"), ("wants", "], recipes: [never]")],
        &[("never", "")],
    );
    project.write(
        "tools/note",
        "until grep -q 'make never' NOTES/log; do sleep 0.1; done\nexit 1\n",
    );
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 1, "{report:#}");
    assert_eq!(project.noted(), ["make never"], "{report:#}");
}

/// `late` rewrites and opens its files while `early` runs, which does not need them. `inside` does not
/// name `late` either, but its key counts one of the files, so it waits.
#[test]
fn a_recipe_costs_no_check_beside_it_its_pass() {
    let project = project(
        &[
            // With it, one check can start at once, so the recipes run beside the checks.
            ("alone", "]"),
            ("early", "], recipes: [first]"),
            ("wants", "], recipes: [late]"),
        ],
        &[("first", "")],
    );
    // Each side waits for the other's mark. The log is no mark: a script that reads it has it as input.
    let turn = |mark: &str| {
        format!(
            "count=0\nuntil [ ! -e NOTES/waits ] || [ -e NOTES/{mark} ]; do\n\
             count=$((count + 1))\n[ $count -lt 300 ] || exit 1\nsleep 0.1\ndone\n"
        )
    };
    let early = format!(
        "[ $1 != early ] || {{ : > NOTES/began\n{}}}\n",
        turn("made")
    );
    let start = "echo \"start $1\" >> NOTES/log\n";
    let late = "for word in one two; do echo $word > gen/late; cat gen/late > lane/late; done\n";
    for (path, text) in [
        ("tools/note", format!("{start}{early}")),
        (
            "tools/late",
            format!(
                "{}{late}echo 'made late' >> NOTES/log\n: > NOTES/made\n",
                turn("began")
            ),
        ),
        (
            ".fastgate/recipes/late.yaml",
            "run: [sh, tools/late]\nreads: [tools/seed]\nwrites: [gen/late, lane/late]\n".into(),
        ),
        (
            ".fastgate/boundaries/inside.yaml",
            check("inside", "]").replace("data/inside", "lane/**"),
        ),
        (".gitignore", "gen\n/lane/late\n".into()),
        ("lane/code", String::new()),
    ] {
        project.write(path, &text);
    }
    project.commit("a recipe beside a check");
    // The watch on a check sees only files that were there when it began.
    for path in ["gen/late", "lane/late"] {
        project.write(path, "old\n");
    }
    let waits = project.notes.join("waits");
    std::fs::write(&waits, "").expect("a file");
    let (report, exit) = project.ask(&["run"]);
    let noted = project.noted();
    assert_eq!(exit, 0, "{noted:?} {report:#}");
    let at = |line: &str| noted.iter().position(|noted| noted == line);
    assert!(at("start early") < at("made late"), "{noted:?}");
    assert!(at("made late") < at("start inside"), "{noted:?}");
    std::fs::remove_file(waits).expect("removed");
    // Once with nothing changed, and once while the recipe makes the same again.
    for seed in ["one\n", "one more\n"] {
        project.write("tools/seed", seed);
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        let kept =
            ["alone", "early", "inside", "wants"].map(|name| format!("{name}.run passed reused"));
        assert_eq!(states(&report), kept, "{seed}: {report:#}");
    }
}

/// `wants` opens what its recipe made while `early` runs, which does not wait for that recipe. The watch
/// on `early` sees that the file was opened, and not by whom. Alone, what it sees is its own.
#[cfg(target_os = "linux")]
#[test]
fn what_a_check_beside_it_opens_is_not_its_own() {
    let project = project(
        &[
            // With it, one check can start at once, so the recipes run beside the checks.
            ("alone", "]"),
            ("early", "], recipes: [own]"),
            ("wants", "], recipes: [given]"),
        ],
        &[],
    );
    let wait = |mark: &str| {
        format!(
            "count=0\nuntil [ -e NOTES/{mark} ]; do\ncount=$((count + 1))\n\
             [ $count -lt 300 ] || exit 1\nsleep 0.1\ndone\n"
        )
    };
    // Recipes run in the order of their names, so the file is there before `early` starts.
    // A script that names the file would have to name its recipe.
    let hidden = "cat \"$(echo zen/ziven | tr z g)\"";
    let note = format!(
        "[ $1 != early ] || {{ : > NOTES/began\n{}[ ! -e NOTES/opens ] || {hidden}\n}}\n",
        wait("opened")
    );
    let recipe = |name: &str, from: &str| {
        format!("run: [sh, tools/{name}]\nreads: [{from}]\nwrites: [gen/{name}]\n")
    };
    let make = |name: &str, from: &str| format!("mkdir -p gen\ncat {from} > gen/{name}\n");
    for (path, text) in [
        ("tools/note", note),
        (
            "tools/open",
            format!("{}cat gen/given\n: > NOTES/opened\n", wait("began")),
        ),
        ("tools/own", make("own", "top")),
        ("tools/given", make("given", "tools/seed")),
        (".fastgate/recipes/own.yaml", recipe("own", "top")),
        (
            ".fastgate/recipes/given.yaml",
            recipe("given", "tools/seed"),
        ),
        (
            ".fastgate/boundaries/wants.yaml",
            check("wants", "], recipes: [given]").replace("tools/note", "tools/open"),
        ),
        // A pattern that could match in any folder holds no file that it doesn't name.
        (
            ".fastgate/boundaries/early.yaml",
            check("early", "], recipes: [own]")
                .replace("[data/early]", "[data/early, \"**/*.mark\"]"),
        ),
    ] {
        project.write(path, &text);
    }
    project.commit("a check beside one that opens a made file");
    let ask = |words: &[&str]| {
        let (report, exit) = project.ask(words);
        assert_eq!(exit, 0, "{words:?}: {report:#}");
        report
    };
    let report = ask(&["run"]);
    assert!(!report.to_string().contains("FG2048"), "{report:#}");
    project.write("tools/seed", "two\n");
    let report = ask(&["run"]);
    let want = [
        "alone.run passed reused",
        "early.run passed reused",
        "wants.run passed fresh",
    ];
    assert_eq!(states(&report), want, "{report:#}");
    // Now it opens the file itself, and runs with nothing beside it.
    std::fs::write(project.notes.join("opens"), "").expect("a file");
    project.write("data/early", "new\n");
    let report = ask(&["run", "early.run"]);
    assert!(report.to_string().contains("gen/given"), "{report:#}");
    assert_eq!(
        states(&ask(&["run", "early.run"])),
        ["early.run passed reused"]
    );
    project.write("gen/given", "three\n");
    assert_eq!(
        states(&ask(&["run", "early.run"])),
        ["early.run passed fresh"]
    );
}

/// The ready recipe waits for the parallel check, so its share cannot go back before the
/// check reports its width. The recipe behind it needs no thread while it waits.
#[cfg(target_os = "linux")]
#[test]
fn a_ready_recipe_starts_wide_then_asks_for_its_measured_share() {
    use rustix::fs::{CWD, Mode, mkfifoat};

    let mut project = project(
        &[
            ("wide", "], parallel: true, limit: 30s"),
            ("needs", "], recipes: [last]"),
        ],
        &[("first", "limit: 30s\n"), ("last", "recipes: [first]\n")],
    );
    project.sample.machine("cpu=8");
    crate::queue::set_home(&project.sample, crate::queue::GLOBAL);
    project.env.push(crate::common::FIXED_QUEUE);
    mkfifoat(CWD, project.notes.join("width"), Mode::RUSR | Mode::WUSR).unwrap();
    project.write(
        "tools/note",
        "if [ \"$1\" = wide ]; then echo \"$FASTGATE_LEASE_THREADS\" > NOTES/width; fi\n",
    );
    project.write(
        "tools/make",
        "mkdir -p gen\nif [ \"$1\" = first ]; then read -r wide < NOTES/width; \
         echo \"$wide $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS\" > NOTES/log; fi\n\
         cp tools/seed gen/$1\n",
    );
    project.commit("record the widths");
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(project.noted(), ["4 4 4"]);
    let (report, exit) = project.ask(&["run", "--no-cache"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(project.noted(), ["7 1 1"]);
}

#[cfg(target_os = "linux")]
fn failed_beside(command: &str) -> Vec<String> {
    use rustix::fs::{CWD, Mode, mkfifoat};

    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: ['**']\ncase-limit: 30s\ncustom:\n  \
             red: { type: test, run: [sh, red], reads: [] }\n  \
             other: { type: test, run: [sh, other], reads: [] }\n",
        ),
        ("red", "read -r signal < NOTES/ready\nexit 1\n"),
        (
            "other",
            &format!("exec 3> NOTES/ready\n{command}\necho ready >&3\n"),
        ),
        ("input", "before\n"),
        ("missing", "tracked\n"),
    ]);
    std::fs::remove_file(project.root().join("missing")).unwrap();
    project.sample.machine("cpu=8");
    project.env.push(crate::common::FIXED_QUEUE);
    mkfifoat(CWD, project.notes.join("ready"), Mode::RUSR | Mode::WUSR).unwrap();
    let (report, exit) = project.ask(&["run", "api.red", "api.other"]);
    assert_eq!(exit, 1, "{report:#}");
    report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FG6034")
        .map(|d| d["cause"].as_str().unwrap().to_owned())
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_created_by_a_peer_does_not_date_a_failure() {
    for change in [
        "echo before > input",
        "echo back > missing",
        "echo new > on",
    ] {
        let notes = failed_beside(change);
        assert!(notes.is_empty(), "{change}: {notes:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_failure_still_reports_an_edited_or_deleted_input() {
    for change in ["echo changed > input", "rm input"] {
        let notes = failed_beside(change);
        assert!(
            notes.iter().any(|n| n.contains("input")),
            "{change}: {notes:?}"
        );
    }
}

#[test]
fn explain_older_results_covers_failed_checks_and_shared_builds() {
    let sample = crate::common::Sample::new();
    let text = crate::common::stdout(&sample.run(&["explain", "FG6034"]));
    for term in ["failed check", "build", "current code"] {
        assert!(text.contains(term), "{text}");
    }
}
