//! Another target's build tool writes into its own output folder between the look after the shared
//! steps and the look of a worker.
use super::preparation::{consumers, handing, put, recommit};
use super::*;
use crate::verdict_cache::built_beside::Builds;
use crate::verdict_cache::preparation::{Evidence, Seal};

/// The program that the tool of `native` builds. Nothing marks its folder as a cache, and the
/// folder it is in is new in a fresh checkout too.
const PROGRAM: &str = "out/build/app";

/// How the worker of `web`, which counts every file, starts.
#[derive(Debug, PartialEq)]
enum Starts {
    /// As if nothing had moved.
    Whole,
    /// Without a pass, for this reason, and whether the run warns.
    Unkept(String, bool),
    Not,
}

fn unkept(path: &str, moved: &str, warns: bool) -> Starts {
    let why = format!(
        "`{path}` {moved} after the steps it needs had run, so no pass can say what they read"
    );
    Starts::Unkept(why, warns)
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
    match worker.verify_preparation("web", seen.snapshots.get("web"), &seal) {
        Ok(true) => {
            assert!(worker.pending.contains_key("web"), "it can store its pass");
            Starts::Whole
        }
        Ok(false) => {
            assert!(!worker.pending.contains_key("web"), "it can store no pass");
            let warns = worker.wrong.iter().any(|said| said.code.id == "FG6046");
            Starts::Unkept(worker.decisions["web"].1.why.clone(), warns)
        }
        Err(_) => Starts::Not,
    }
}

fn all(run: &Run) -> Builds {
    run.builds(|_| true)
}

const NAMES: &str = "inputs=['seed']";

#[test]
fn what_another_targets_tool_builds_stops_no_consumer() {
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    // The first build of a checkout.
    assert_eq!(starts(&beside(NAMES), build, all), Starts::Whole);
    let new = unkept(PROGRAM, "appeared", false);
    assert_eq!(starts(&beside(""), build, all), new, "no step saw it");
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
    let read = unkept(PROGRAM, "changed", true);
    assert_eq!(
        starts(&built(""), build, all),
        read,
        "a step may have read it"
    );
}

#[test]
fn what_a_step_names_and_what_nobody_builds_still_stop_the_consumer() {
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    for inputs in [
        "inputs=['seed','out/build/app']",
        "inputs=['seed','out/**']",
    ] {
        assert_eq!(starts(&built(inputs), build, all), Starts::Not, "{inputs}");
    }
    // `native` reuses its pass, so its tool does not run, and a stranger wrote the file.
    let reused = |run: &Run| run.builds(|name| name != "native");
    assert_eq!(starts(&beside(NAMES), build, reused), Starts::Not);
    // The project says that a test reads it.
    let mut c = beside(NAMES);
    let ignore = fs::read_to_string(c.loaded.root.join(".fastignore")).unwrap();
    c.write(".fastignore", &format!("{ignore}!/out/build/app\n"));
    recommit(&mut c);
    assert_eq!(starts(&c, build, all), Starts::Not);
    for other in ["web/run", "seed", "notes/new", "out/other"] {
        let more = |c: &Checkout| {
            build(c);
            put(c, other, "echo other\n");
        };
        assert_eq!(starts(&beside(NAMES), more, all), Starts::Not, "{other}");
        assert_eq!(starts(&beside(""), more, all), Starts::Not, "{other}");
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
    let new = unkept("net/obj/net.dll", "appeared", false);
    assert_eq!(starts(&beside(""), build, net), new);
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
