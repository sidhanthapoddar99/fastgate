//! Something writes a file that Git ignores between the look after the shared steps and the look of a
//! worker, such as the build tool of another target or its command.
use super::preparation::{consumers, handing, put, recommit};
use super::*;
use crate::verdict_cache::Mark;
use crate::verdict_cache::built_beside::Builds;
use crate::verdict_cache::preparation::{Evidence, Seal};
use fastgate_cache::Unkeyable;
use fastgate_graph::{Graph, Print, RunGraph};
use fastgate_store::run_graphs;

#[cfg(all(test, unix))]
mod links;

/// The program that the tool of `native` builds. Nothing marks its folder as a cache, and the
/// folder it is in is new in a fresh checkout too.
const PROGRAM: &str = "out/build/app";
/// The file that declares `web`.
const FRONT: &str = ".fastgate/boundaries/web-src.toml";

/// How the worker of `web`, which counts every file, starts.
#[derive(Debug, PartialEq)]
enum Starts {
    /// As if nothing had moved.
    Whole,
    /// Without a pass, for this reason, and whether the run warns.
    Unkept(String, bool),
    Not,
}

/// A step without `inputs` may have looked for the new file at `path`.
fn new(path: &str) -> Starts {
    let why = format!(
        "`{path}` appeared after the recipes it needs had run, and a recipe that names no `reads` \
         may have looked for it"
    );
    Starts::Unkept(why, false)
}

/// A step without `inputs` may have read the file at `path`.
fn read(path: &str) -> Starts {
    let why = format!(
        "`{path}` changed after the recipes it needs had run, so no pass can say what they read"
    );
    Starts::Unkept(why, true)
}

/// A step without `outputs` may have made the file at `path`.
fn made(path: &str) -> Starts {
    let why = format!(
        "`{path}` changed after the recipes it needs had run, and a recipe that names no `writes` \
         may have made it"
    );
    Starts::Unkept(why, true)
}

/// `web` behind a step that names `inputs`, beside `native`, whose tool names `out/build`.
fn beside(inputs: &str) -> Checkout {
    let mut c = consumers();
    let step = format!("[step.build]\ncommand=['sh','prepare']\n{inputs}\n");
    c.write("fastgate.toml", &step);
    c.write(
        ".gitignore",
        "node_modules/\ntarget/\n/out/\n/notes/\nobj/\n",
    );
    recommit(&mut c);
    c
}

/// [`beside`] where an earlier run built the program.
fn built(inputs: &str) -> Checkout {
    let c = beside(inputs);
    put(&c, PROGRAM, "older");
    c
}

/// How `web` starts when `change` happens between the two looks and `builds` tells the builds of
/// the run from what the coordinator found.
fn starts(
    c: &Checkout,
    change: impl FnOnce(&Checkout),
    builds: impl FnOnce(&Run) -> Builds,
) -> Starts {
    met(c, change, builds, |worker, whole| match whole {
        Ok(true) => {
            assert!(worker.pending.contains_key("web"), "it can store its pass");
            Starts::Whole
        }
        Ok(false) => {
            assert!(!worker.pending.contains_key("web"), "it can store no pass");
            let warns = worker.wrong.iter().any(|said| said.code.id == "FG6046");
            let why = &worker.decisions["web"].1.why;
            let (why, advice) = why.split_once(". ").unwrap_or((why, ""));
            assert_eq!(why.contains("appeared"), advice.contains(".fastignore"));
            Starts::Unkept(why.to_owned(), warns)
        }
        Err(_) => Starts::Not,
    })
}

/// What `then` says of the worker of [`starts`] and of whether its pass can rest on the steps.
fn met<T>(
    c: &Checkout,
    change: impl FnOnce(&Checkout),
    builds: impl FnOnce(&Run) -> Builds,
    then: impl FnOnce(Run<'_>, Result<bool, Unkeyable>) -> T,
) -> T {
    let lang = StubRust {
        builds: vec![c.loaded.root.join("out/build")],
        builds_for: Some("native"),
        ..StubRust::default()
    };
    let languages = Languages::new().with(&lang);
    let dir = c.claim("coordinator");
    let mut coordinator = c.run(&c.home, &dir, &languages);
    coordinator.capture_preparation();
    let asked = c.asked(&c.names).into_iter();
    coordinator.part_snapshots(asked.map(|(name, env)| (name, env, Vec::new())).collect());
    let mut rows = coordinator.take_preparation();
    let builds = builds(&coordinator);
    coordinator.look_beside(&mut rows, &BTreeMap::new(), &builds);
    let row = rows["web"].as_ref().expect("the coordinator's look");
    let mut seal = Seal::default();
    let hand_over = handing(&dir);
    let mut evidence = Evidence::new(&hand_over);
    evidence.attach(&mut seal, &row.paths);
    seal.beside.clone_from(&row.beside);
    change(c);

    let dir = c.claim("web");
    let mut worker = c.run(&c.home, &dir, &languages);
    worker.set_coordinator_snapshot("web", Some(row.snapshot.clone()), None);
    worker.expect_preparation("web", &seal);
    let seen = worker.look_up(c.asked(&["web".to_owned()]), &[]);
    let whole = worker.verify_preparation("web", seen.snapshots.get("web"), &seal);
    then(worker, whole)
}

fn all(run: &Run) -> Builds {
    run.builds(|_| true)
}

const NAMES: &str = "inputs=['seed']";
/// It says what it makes too.
const SAYS: &str = "inputs=['seed']\noutputs=['gen/out']";

#[test]
fn what_another_targets_tool_builds_stops_no_consumer() {
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    // The first build of a checkout.
    assert_eq!(starts(&beside(NAMES), build, all), Starts::Whole);
    assert_eq!(
        starts(&beside(""), build, all),
        new(PROGRAM),
        "no step saw it"
    );
    let c = beside("");
    put(
        &c,
        &format!("out/build/{}", fastgate_base::ignored::CARGO_MARKER),
        "{}",
    );
    let profile = |c: &Checkout| fs::create_dir(c.loaded.root.join("out/build/debug")).unwrap();
    assert_eq!(
        starts(&c, profile, all),
        Starts::Whole,
        "no program is in it"
    );
    // Every later one.
    assert_eq!(starts(&built(NAMES), build, all), Starts::Whole);
    assert_eq!(
        starts(&built(""), build, all),
        read(PROGRAM),
        "a step may have read it"
    );
}

/// No tool names this one. A command of another target can write it, and so can a person.
const NOTE: &str = "notes/one";

/// A checkout that holds the file already.
fn noted(inputs: &str) -> Checkout {
    let c = beside(inputs);
    put(&c, NOTE, "one");
    c
}

fn none(run: &Run) -> Builds {
    run.builds(|_| false)
}

#[test]
fn an_ignored_file_that_no_step_names_stops_no_consumer() {
    let write = |c: &Checkout| put(c, NOTE, "two");
    let remove = |c: &Checkout| fs::remove_file(c.loaded.root.join(NOTE)).unwrap();
    // It came after every step, so none of them made it.
    assert_eq!(starts(&beside(SAYS), write, none), Starts::Whole);
    assert_eq!(starts(&beside(NAMES), write, none), Starts::Whole);
    assert_eq!(starts(&beside(""), write, none), new(NOTE));

    assert_eq!(starts(&noted(SAYS), write, none), Starts::Whole);
    assert_eq!(starts(&noted(NAMES), write, none), made(NOTE));
    assert_eq!(starts(&noted(""), write, none), read(NOTE));

    // It holds what the step left, whoever wrote it again.
    let again = |c: &Checkout| {
        fs::remove_file(c.loaded.root.join(NOTE)).unwrap();
        put(c, NOTE, "one");
    };
    assert_eq!(starts(&noted(NAMES), again, none), Starts::Whole);
    assert_eq!(starts(&noted(""), again, none), read(NOTE));

    assert_eq!(starts(&noted(SAYS), remove, none), Starts::Whole);
    for inputs in [NAMES, ""] {
        let Starts::Unkept(why, true) = starts(&noted(inputs), remove, none) else {
            panic!("a step may have used the file that is gone");
        };
        assert!(why.starts_with("an ignored file changed"), "{why}");
    }
}

/// One of the steps does not say what it reads, so nobody knows what they all read.
#[test]
fn every_step_before_a_consumer_has_to_name_its_inputs() {
    let write = |c: &Checkout| put(c, NOTE, "two");
    for (silent, found) in [("", read(NOTE)), (NAMES, made(NOTE)), (SAYS, Starts::Whole)] {
        let mut c = noted(SAYS);
        let step = format!(
            "[step.build]\ncommand=['sh','prepare']\n{SAYS}\n[step.silent]\ncommand=['true']\n{silent}\n"
        );
        c.write("fastgate.toml", &step);
        let front = fs::read_to_string(c.loaded.root.join(FRONT)).unwrap();
        let both = front.replace("needs=['build']", "needs=['build','silent']");
        assert_ne!(both, front);
        c.write(FRONT, &both);
        recommit(&mut c);
        assert_eq!(starts(&c, write, none), found, "{silent}");
    }
}

/// A build and a stranger wrote at once. The build alone costs nothing.
#[test]
fn a_build_does_not_hide_what_else_moved() {
    let write = |c: &Checkout| {
        put(c, PROGRAM, "built");
        put(c, NOTE, "two");
    };
    let there = |inputs: &str| {
        let c = noted(inputs);
        put(&c, PROGRAM, "older");
        c
    };
    assert_eq!(starts(&there(SAYS), write, all), Starts::Whole);
    assert_eq!(starts(&there(NAMES), write, all), made(NOTE));
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    assert_eq!(starts(&there(NAMES), build, all), Starts::Whole);
    assert_eq!(starts(&there(NAMES), build, none), made(PROGRAM));
}

#[test]
fn what_a_step_names_still_stops_the_consumer() {
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    for inputs in [
        "inputs=['seed','out/build/app']",
        "inputs=['seed','out/**']",
        "inputs=['seed','out']",
    ] {
        assert_eq!(starts(&built(inputs), build, all), Starts::Not, "{inputs}");
        assert_eq!(starts(&beside(inputs), build, all), Starts::Not, "{inputs}");
    }
}

#[test]
fn a_file_that_git_does_not_ignore_and_a_package_still_stop_the_consumer() {
    let site = "web/.venv/lib/python3.14/site-packages";
    let record = format!("{site}/pkg-1.0.dist-info/RECORD");
    let packages = [
        (
            "web/node_modules/pkg/package.json",
            "{\"version\":\"2.0.0\"}",
        ),
        (
            "web/node_modules/new/package.json",
            "{\"version\":\"1.0.0\"}",
        ),
        (&*record, "pkg/__init__.py,sha256=other,1\n"),
        // Something installed the same package again, and may not have ended.
        (&*record, "pkg/__init__.py,sha256=one,1\n"),
    ];
    let listed = ["web/run", "web/new", "seed"].map(|path| (path, "echo other\n"));
    for inputs in [SAYS, NAMES, ""] {
        for (other, text) in packages.into_iter().chain(listed) {
            let mut c = beside(inputs);
            c.write(".gitignore", "node_modules/\n.venv/\n/out/\n");
            recommit(&mut c);
            put(&c, "web/.venv/pyvenv.cfg", "home = /usr/bin\n");
            put(&c, &record, "pkg/__init__.py,sha256=one,1\n");
            put(&c, &format!("{site}/pkg/__init__.py"), "x");
            let more = |c: &Checkout| {
                put(c, PROGRAM, "built");
                put(c, other, text);
            };
            assert_eq!(starts(&c, more, all), Starts::Not, "{inputs}: {other}");
        }
    }
}

/// A .NET build writes `bin` and `obj` in every project, and names no folder before.
#[test]
fn the_folders_that_a_tool_makes_in_every_project_count_as_built() {
    let net = |_: &Run| {
        let c = beside("");
        let text = "paths=['net/**']\n[target.net]\nrunner='dotnet'\n";
        c.write(".fastgate/boundaries/net-src.toml", text);
        put(&c, "net/net.csproj", "<Project/>");
        let root = c.loaded.root.clone();
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        Builds::of(&loaded.config.runs["net"].kind, &[])
    };
    let build = |c: &Checkout| put(c, "net/obj/net.dll", "built");
    assert_eq!(starts(&beside(""), build, net), new("net/obj/net.dll"));
}

/// What moves while the steps run. The steps run again when one of them may have read it.
#[test]
fn a_build_that_no_step_reads_runs_no_step_again() {
    let again = |c: Checkout, change: &dyn Fn(&Checkout)| {
        let lang = StubRust {
            builds: vec![c.loaded.root.join("out/build")],
            builds_for: Some("native"),
            ..StubRust::default()
        };
        let (dir, languages) = (c.claim("coordinator"), Languages::new().with(&lang));
        // A run makes the folder of a build before it looks.
        fs::create_dir_all(c.loaded.root.join("out/build")).unwrap();
        let mut run = c.run(&c.home, &dir, &languages);
        let mut look = || {
            run.capture_preparation();
            let asked = c.asked(&c.names).into_iter();
            run.part_snapshots(asked.map(|(name, env)| (name, env, Vec::new())).collect());
            run.take_preparation()
        };
        let before = look();
        change(&c);
        let after = look();
        let builds = all(&run);
        let (unsettled, still) = run.unsettled(&BTreeMap::new(), (&before, &after), &builds);
        assert!(!still || unsettled.is_empty(), "{unsettled:?}");
        !still
    };
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    assert!(!again(beside(NAMES), &build), "the first build");
    assert!(!again(built(NAMES), &build), "a later one");
    assert!(again(built(""), &build), "a step may have read the program");
    let folder = |c: &Checkout| fs::create_dir_all(c.loaded.root.join("out/build/deep")).unwrap();
    assert!(!again(built(NAMES), &folder), "a folder");
    let named = "inputs=['seed','out/build/app']";
    assert!(again(built(named), &build), "a step reads it");
    for other in ["web/run", "seed", "out/other"] {
        let more = |c: &Checkout| {
            build(c);
            put(c, other, "echo other\n");
        };
        assert!(again(built(NAMES), &more), "{other}");
    }
    let gone = |c: &Checkout| {
        build(c);
        put(c, "out/passing", "read and removed");
        fs::remove_file(c.loaded.root.join("out/passing")).unwrap();
    };
    assert!(again(built(NAMES), &gone), "a file that came and went");
}

/// A look of an ordinary run at `web`, and what `then` does with the run.
fn looked<T>(c: &Checkout, name: &str, then: impl FnOnce(Run<'_>) -> T) -> T {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(name);
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all(&c.asked(&["web".to_owned()]));
    then(run)
}

/// How many greens the run graph would answer the work `print` with.
fn greens(c: &Checkout, print: Print) -> usize {
    let kept = run_graphs::all(&c.home).unwrap().remove(0);
    let mut graph = Graph::open(&kept.folder).unwrap();
    let work = graph.find(&[print]).unwrap().remove(0);
    work.map_or(0, |work| work.answers(None).len())
}

/// Such a run looked for a pass, and the graph was asked about the same files. Neither may answer
/// for it: it leaves no row and no comparison, and its red ends the greens of both.
#[test]
fn the_run_graph_gets_no_row_of_a_run_that_can_keep_no_pass_and_its_red_all_the_same() {
    for red in [false, true] {
        let c = built("");
        put(&c, PROGRAM, "built");
        let print = looked(&c, "first", |mut run| {
            let print = run.graph_work("web", &run.pending["web"].choice).print();
            run.mark("web", Mark::Start);
            let _ = run.finish(&passing_report(&["web"]), Ok(()));
            print
        });
        assert_eq!(greens(&c, print), 1);

        put(&c, PROGRAM, "older");
        let since = std::time::SystemTime::now();
        let build = |c: &Checkout| put(c, PROGRAM, "built");
        let note = met(&c, build, all, |mut worker, whole| {
            assert!(matches!(whole, Ok(false)), "a step may have read it");
            worker.mark("web", Mark::Start);
            let mut report = passing_report(&["web"]);
            if red {
                report.targets[0].status = TargetStatus::Failed;
                report.targets[0].cases[0].status = CaseStatus::Failed;
                let known = worker.mark("web", Mark::Red { since: Some(since) });
                assert!(!known, "so the coordinator has to remember it");
            }
            worker.finish(&report, Ok(())).notes.remove("web").unwrap()
        });
        assert_eq!(note.graph, None);
        let none = Err("the run had no look at it to end".to_owned());
        assert_eq!(note.told.graph, Some(none));
        if red {
            // By now the program can be another one, and nobody knows over which it was red.
            put(&c, PROGRAM, "newer");
            looked(&c, "coordinator-after", |mut run| {
                let asked = c.asked(&["web".to_owned()]).into_iter();
                let asked = asked.map(|(name, env)| (name, env, Vec::new()));
                run.failed(asked.collect(), &BTreeSet::new(), Some(since));
            });
        }
        assert_eq!(greens(&c, print), usize::from(!red), "red: {red}");
    }
}
