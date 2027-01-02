//! A Cargo build takes the whole run's threads, whatever started beside it, and one build of a
//! run goes at a time. The kernel shares the cores: a build's processes have a lower priority than
//! the test cases. The fixtures count the jobs that really ran, from build scripts that log their
//! spans, not the job count a build was started with.

#[cfg(target_os = "linux")]
mod growth;

use super::rust_pool::{boundary, own_harness};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{
    FIXED_QUEUE, LIGHT_JOBS, RUN_MEMORY, Sample, fixture, guard_off, target, write,
};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// The threads of the run's share.
const MACHINE: usize = 4;

/// Appends a line to `$file` in the workspace: when it started, when it ended, its package, and its
/// own priority (0 is normal, more is lower), around a sleep of `$millis`. `$file.running` holds the
/// start of each that runs. While `$file.wide` holds a number, each goes on until that many have run
/// at once.
const TIMED: &str = r#"
fn timed(file: &str, millis: u64) {
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let start = now();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let running = root.join(format!("{file}.running"));
    let own = running.join(std::process::id().to_string());
    std::fs::create_dir_all(&running).unwrap();
    std::fs::write(&own, start.to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(millis));
    let (wide, met) = (root.join(format!("{file}.wide")), root.join(format!("{file}.met")));
    let least = || std::fs::read_to_string(&wide).ok()?.trim().parse::<usize>().ok();
    for _ in 0..30_000 {
        if met.exists() || least().is_none() {
            break;
        }
        if Some(std::fs::read_dir(&running).unwrap().count()) >= least() {
            std::fs::write(&met, "").unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::remove_file(own).unwrap();
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let nice = stat.rsplit(") ").next().and_then(|rest| rest.split(' ').nth(16)).unwrap_or("0");
    let line = format!("{start} {} {} {nice}\n", now(), env!("CARGO_PKG_NAME"));
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(root.join(file)).unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
}
"#;

/// One build script or case that ran.
#[derive(Debug, Clone)]
struct Span {
    from: f64,
    to: f64,
    package: String,
    nice: i32,
}

fn spans(root: &Path, file: &str) -> Vec<Span> {
    let text = fs::read_to_string(root.join(file)).unwrap_or_default();
    text.lines()
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            Span {
                from: words[0].parse().expect("a start"),
                to: words[1].parse().expect("an end"),
                package: words[2].to_owned(),
                nice: words[3].parse().expect("a priority"),
            }
        })
        .collect()
}

/// The most of `spans` that ran at once, counted at each one's start from `after` on.
fn most(spans: &[Span], after: f64) -> usize {
    let at = |moment: f64| {
        let running = |span: &&Span| span.from <= moment && moment < span.to;
        spans.iter().filter(running).count()
    };
    let starts = spans.iter().map(|span| span.from);
    starts
        .filter(|start| *start >= after)
        .map(at)
        .max()
        .unwrap_or(0)
}

/// Those of `spans` that a package or its slow crates made.
fn of(spans: &[Span], package: &str) -> Vec<Span> {
    let own = spans
        .iter()
        .filter(|span| span.package.starts_with(package));
    own.cloned().collect()
}

/// How many `cases` of `package` ran between the start of the first of `jobs` and the end of the last.
fn cases_within(cases: &[Span], package: &str, jobs: &[Span]) -> usize {
    let first = jobs.iter().map(|job| job.from).fold(f64::MAX, f64::min);
    let last = jobs.iter().map(|job| job.to).fold(0.0, f64::max);
    let within = |case: &&Span| first < case.from && case.to < last;
    of(cases, package).iter().filter(within).count()
}

/// The most GiB that `jobs`, at 2 each, and `cases`, at 1.5 each, were charged at once.
fn most_held(jobs: &[Span], cases: &[Span]) -> f64 {
    let at = |spans: &[Span], moment: f64| {
        let running = |span: &&Span| span.from <= moment && moment < span.to;
        spans.iter().filter(running).count() as f64
    };
    let held = |moment: f64| 2.0 * at(jobs, moment) + 1.5 * at(cases, moment);
    let starts = jobs.iter().chain(cases).map(|span| span.from);
    starts.map(held).fold(0.0, f64::max)
}

/// [`workspace_of`] with nothing but these groups of tests.
fn workspace(groups: &str, packages: &[(&str, usize, usize)]) -> Sample {
    workspace_of(&[("boundaries/rust.yaml", &boundary(groups))], packages)
}

/// A workspace whose `packages`, each with `cases` cases of 300 ms, also depend on `slow` crates of
/// their own, `<package>-s1` and on, whose build scripts hold a job for a second each.
fn workspace_of(config: &[(&str, &str)], packages: &[(&str, usize, usize)]) -> Sample {
    let sample = Sample::with_config(config);
    let root = sample.dir.path();
    let mut crates: Vec<(String, String, String)> = Vec::new();
    for (name, slow, cases) in packages {
        let slow: Vec<String> = (1..=*slow).map(|n| format!("{name}-s{n}")).collect();
        let needs = slow
            .iter()
            .map(|s| format!("{s} = {{ path = '../{s}' }}\n"));
        let needs = format!("[dependencies]\n{}", needs.collect::<String>());
        let cases = (0..*cases)
            .map(|n| format!("#[test]\nfn case{n}() {{ timed(\"case-times\", 300); }}\n"));
        let source = format!("#![cfg(test)]\n{TIMED}{}", cases.collect::<String>());
        crates.push(((*name).to_owned(), needs, source));
        crates.extend(slow.into_iter().map(|s| (s, String::new(), String::new())));
    }
    let listed: Vec<_> = crates
        .iter()
        .map(|(name, extra, source)| (name.as_str(), extra.as_str(), source.as_str()))
        .collect();
    write_workspace(root, &listed);
    let script = format!("{TIMED}\nfn main() {{ timed(\"build-times\", 1000); }}\n");
    for (name, ..) in crates.iter().filter(|(name, ..)| name.contains("-s")) {
        write(root, &format!("{name}/build.rs"), &script);
    }
    generate_lockfile(root);
    sample
}

/// What a case does first that waits for a file in the workspace.
const AFTER: &str = r#"
fn after(file: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(file);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while !path.exists() {
        assert!(std::time::Instant::now() < end, "no {file}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
"#;

/// Lets each case of `package` begin only once a build script of the crates of `other` runs, so how
/// soon that build starts on a busy machine decides nothing.
fn cases_wait_for_builds(root: &Path, package: &str, (other, slow): (&str, usize)) {
    let edit = |path: String, from: &str, to: &str| {
        let text = fs::read_to_string(root.join(&path)).expect("a source");
        assert!(text.contains(from), "{path}: {text}");
        write(root, &path, &text.replace(from, to));
    };
    let lib = format!("{package}/src/lib.rs");
    edit(lib.clone(), "{ timed(", "{ after(\"builds\"); timed(");
    edit(lib, TIMED, &format!("{TIMED}{AFTER}"));
    let begins = "fn main() { std::fs::write(\"../builds\", \"\").unwrap();";
    for n in 1..=slow {
        edit(format!("{other}-s{n}/build.rs"), "fn main() {", begins);
    }
}

/// The tests of the package `name`, with their output in a folder of its own.
fn rust(name: &str) -> String {
    rust_with(name, "")
}

/// [`rust`] with `more` keys, each with a comma before it.
fn rust_with(name: &str, more: &str) -> String {
    format!("{name}: {{ packages: [{name}], case-limit: 600s, target-dir: target-{name}{more} }}\n")
}

/// A recipe that ends once the workspace has the file `name`.
fn until(name: &str) -> String {
    format!("run: [sh, -c, 'until [ -e {name} ]; do sleep 0.05; done']\nreuse: false\n")
}

fn run(sample: &Sample, checks: &[&str]) -> Value {
    run_with(sample, checks, &[])
}

/// [`run`], with `extra` set in the run's environment as well.
fn run_with(sample: &Sample, checks: &[&str], extra: &[(&str, &str)]) -> Value {
    let args = [
        &["run", "--only", "tests"][..],
        checks,
        &["--json", "--no-fail-fast"],
    ]
    .concat();
    let home = sample.home.path().join("fastgate");
    let vars = [&[FIXED_QUEUE, RUN_MEMORY], extra].concat();
    let (doc, exit) = fixture::run_json(sample.dir.path(), &home, &args, &vars);
    let logs = || {
        let rows = doc["targets"].as_array().into_iter().flatten();
        let read = |row: &Value| fs::read_to_string(row["log"].as_str()?).ok();
        rows.filter_map(read).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(exit, 0, "{doc}\n{}", logs());
    doc
}

/// A gate over every check with eight threads and `memory`.
fn gate(sample: &Sample, memory: &str) -> Value {
    let limits = ["--max-threads", "8", "--max-memory", memory];
    let args = [&["run", "--only", "tests", "--json"], &limits[..]].concat();
    let home = sample.home.path().join("fastgate");
    let settings = [FIXED_QUEUE, LIGHT_JOBS];
    let (doc, exit) = fixture::run_json(sample.dir.path(), &home, &args, &settings);
    assert_eq!(exit, 0, "{doc}");
    doc
}

/// The boundary `rust` with these groups and the command `peer`, which runs `script` and could use
/// every thread.
fn beside_a_peer(groups: &str, script: &str) -> String {
    let rust = boundary(groups);
    format!("{rust}custom:\n  peer: {{ type: test, parallel: true, run: [sh, -c, '{script}'] }}\n")
}

/// `peer` has half the threads until six build jobs ended. Once it is done nothing else can use
/// the cores, so the build that started beside it runs on all of them.
#[test]
fn a_build_goes_on_at_the_runs_full_width_when_its_neighbours_end() {
    let rust = beside_a_peer(
        &rust("big"),
        "i=0; while [ \"$(cat build-times 2>/dev/null | wc -l)\" -lt 6 ] && [ $i -lt 6000 ]; do \
         sleep 0.1; i=$((i + 1)); done; date +%s.%N > peer-ended",
    );
    let sample = workspace_of(&[("boundaries/rust.yaml", &rust)], &[("big", 30, 1)]);
    sample.machine("cpu=4");
    let root = sample.dir.path();
    run(&sample, &["rust.big", "rust.peer"]);
    let jobs = spans(root, "build-times");
    let ended = fs::read_to_string(root.join("peer-ended")).expect("peer ran");
    let ended: f64 = ended.trim().parse().expect("a time");
    let first = jobs.iter().map(|job| job.from).fold(f64::MAX, f64::min);
    assert!(first < ended, "the build started beside peer: {jobs:?}");
    assert_eq!(
        most(&jobs, ended),
        MACHINE,
        "peer ended at {ended}: {jobs:?}"
    );
}

/// Starts as many processes as Cargo tells it to, each of which notes its own priority.
#[cfg(target_os = "linux")]
const FANS_OUT: &str = r#"fn main() {
    let jobs: usize = std::env::var("NUM_JOBS").unwrap().parse().unwrap();
    let log = "read -r stat < /proc/self/stat; set -- ${stat##*) }; shift 16; echo $1 >> ../fanned";
    let start = |_| std::process::Command::new("sh").args(["-c", log]).spawn().unwrap();
    let started: Vec<_> = (0..jobs).map(start).collect();
    for mut one in started {
        assert!(one.wait().unwrap().success());
    }
}"#;

/// `alpha` and `beta` write folders of their own, so no lock of Cargo's keeps them apart. The run
/// still builds them one after the other, each on all of its threads, so the compilers never pass
/// what one build was given. Only the compile call is wide: `beta` runs its cases one by one.
#[test]
fn builds_of_one_run_take_turns_and_each_gets_the_full_width() {
    let groups = rust("alpha") + &rust_with("beta", ", parallel: false");
    let sample = workspace(&groups, &[("alpha", 8, 2), ("beta", 8, 12)]);
    sample.machine("cpu=4");
    let root = sample.dir.path();
    #[cfg(target_os = "linux")]
    write(root, "beta/build.rs", FANS_OUT);
    run(&sample, &["rust.alpha", "rust.beta"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    let (alpha, beta) = (of(&jobs, "alpha"), of(&jobs, "beta"));
    assert_eq!((alpha.len(), beta.len()), (8, 8), "{jobs:?}");
    let widths = (most(&alpha, 0.0), most(&beta, 0.0));
    assert_eq!(widths, (MACHINE, MACHINE), "{jobs:?}");
    assert_eq!(most(&jobs, 0.0), MACHINE, "one build at a time: {jobs:?}");
    let capped = of(&cases, "beta");
    assert_eq!((capped.len(), most(&capped, 0.0)), (12, 1), "{cases:?}");
    #[cfg(target_os = "linux")]
    only_what_builds_steps_back(root, &jobs, &cases);
}

/// The jobs of a build, and what a build script starts, have a lower priority. A case, and the
/// binary Cargo built for it, keep theirs. Cargo tells the script the jobs that the build itself has.
#[cfg(target_os = "linux")]
fn only_what_builds_steps_back(root: &Path, jobs: &[Span], cases: &[Span]) {
    let own = rustix::process::nice(0).expect("this test's own priority");
    assert!(jobs.iter().all(|job| job.nice > own), "{own}: {jobs:?}");
    assert!(
        cases.iter().all(|case| case.nice == own),
        "{own}: {cases:?}"
    );
    let fanned = fs::read_to_string(root.join("fanned")).expect("the script ran");
    let nice = fanned.lines().map(|n| n.parse().expect("a priority"));
    let nice: Vec<i32> = nice.collect();
    assert_eq!(nice.len(), MACHINE, "{nice:?}");
    assert!(nice.iter().all(|nice| *nice > own), "{own}: {nice:?}");
}

/// 9 GiB fund three compiler jobs of 2 GiB and room for a case of 1.5 GiB, over every build of the
/// run together. A case takes its memory from the same amount, whichever of them started first. The
/// cases of `early` wait until `late` builds.
#[test]
fn a_build_and_the_cases_beside_it_share_one_amount_of_memory() {
    if guard_off() {
        return;
    }
    let sample = workspace(
        &(rust("early") + &rust("late")),
        &[("early", 8, 24), ("late", 16, 1)],
    );
    let root = sample.dir.path();
    cases_wait_for_builds(root, "early", ("late", 16));
    gate(&sample, "9GiB");
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (24, 3), "{jobs:?}");
    let most = most_held(&jobs, &cases);
    assert!(most <= 9.0, "{most} GiB of 9: {jobs:?}, {cases:?}");
    let beside = cases_within(&cases, "early", &of(&jobs, "late"));
    assert!(beside >= 1, "no case beside a build: {jobs:?}, {cases:?}");
}

/// A plain run's builds start no more jobs than its memory funds. This one is alone in its run, so
/// 4 GiB pay for two jobs, with no room kept for a case beside them. Its cases keep the run's
/// threads, because each one is charged no more than its thread's part of that memory.
#[test]
fn a_plain_runs_memory_narrows_its_builds_and_not_its_cases() {
    if guard_off() {
        return;
    }
    let sample = workspace(&rust("big"), &[("big", 8, 8)]);
    sample.machine("cpu=4 memory=4GiB");
    let root = sample.dir.path();
    // On a busy host the first case can finish before the fourth gets scheduled.
    write(root, "case-times.wide", &MACHINE.to_string());
    let doc = run_with(
        &sample,
        &["rust.big"],
        &[("FG_TEST_COLD_MEMORY_MIB", "4096")],
    );
    let memory = doc["admission"]["memory_bytes"].as_u64();
    assert_eq!(memory, Some(4 << 30), "{doc}");
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (8, 2), "{jobs:?}");
    assert_eq!((cases.len(), most(&cases, 0.0)), (8, MACHINE), "{cases:?}");
}

/// Everything grows at once: each compiler job fills 1.1 GiB of its 2 and each case 0.8 of its
/// 1.5, on threads for eight of each. The run's hard limit holds less than three of them, so it
/// passes only when what does not fit waits.
#[cfg(target_os = "linux")]
#[test]
fn builds_and_cases_that_fill_their_memory_fit_a_small_limit() {
    // It fills gigabytes, more than the run that started it may have been given.
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    const FILL: &str = "fn fill(mib: usize) {
    let held = std::hint::black_box(vec![1u8; mib << 20]);
    std::thread::sleep(std::time::Duration::from_millis(400));
    drop(held);
}
";
    let sample = workspace(
        &(rust("early") + &rust("late")),
        &[("early", 2, 0), ("late", 4, 0)],
    );
    let root = sample.dir.path();
    for (name, slow) in [("early", 2), ("late", 4)] {
        let cases = (0..8).map(|n| format!("#[test] fn case{n}() {{ fill(820); }}\n"));
        let source = format!("#![cfg(test)]\n{FILL}{}", cases.collect::<String>());
        write(root, &format!("{name}/src/lib.rs"), &source);
        for n in 1..=slow {
            let script = format!("{FILL}fn main() {{ fill(1126); }}\n");
            write(root, &format!("{name}-s{n}/build.rs"), &script);
        }
    }
    gate(&sample, "4GiB");
}

/// `docs` ends its case soon and then runs its doctest, while the many cases of `busy` fill the
/// memory. The doctest call takes its slot and its memory together, so it never holds one while it
/// waits for the other.
#[test]
fn a_doctest_call_and_the_cases_of_another_check_never_wait_for_each_other() {
    if guard_off() {
        return;
    }
    let groups = rust("busy") + &rust_with("docs", ", limit: 30s");
    let sample = workspace(&groups, &[("busy", 0, 0), ("docs", 0, 0)]);
    let case = |n| {
        format!(
            "#[test] fn case{n}() {{ std::thread::sleep(std::time::Duration::from_millis(300)); }}\n"
        )
    };
    let root = sample.dir.path();
    write(
        root,
        "busy/src/lib.rs",
        &(0..60).map(case).collect::<String>(),
    );
    let shown = "/// ```\n/// assert_eq!(1, 1);\n/// ```\npub fn shown() {}\n";
    write(root, "docs/src/lib.rs", &format!("{shown}{}", case(0)));
    // Room for the call or for two cases, never for the call and a case.
    gate(&sample, "3GiB");
}

/// `early` has nothing slow to build, and its cases run while `late` still builds. `late` starts
/// second, because it waits for a recipe, so its long build does not go first. `short` starts once the
/// first job of `late` is done. The rest of that build takes longer than `short` may take in all,
/// and waiting for its turn is not a part of `short`'s own time.
#[test]
fn cases_that_are_built_run_while_another_build_goes_on() {
    let groups = [
        rust("early"),
        rust_with("late", ", recipes: [wait]"),
        rust_with("short", ", recipes: [building], limit: 8s"),
    ];
    let config = [
        ("boundaries/rust.yaml", &*boundary(&groups.concat())),
        ("recipes/wait.yaml", "run: [sleep, '2']\n"),
        ("recipes/building.yaml", &*until("build-times")),
    ];
    let packages = [("early", 0, 120), ("late", 48, 1), ("short", 1, 1)];
    let sample = workspace_of(&config, &packages);
    sample.machine("cpu=4");
    let root = sample.dir.path();
    run(&sample, &["rust.early", "rust.late", "rust.short"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    let beside = cases_within(&cases, "early", &of(&jobs, "late"));
    assert!(beside >= 4, "{beside} beside {jobs:?}, cases: {cases:?}");
}

/// `first`, and `second`, whose slow build starts only once the workspace has the file `name`.
#[cfg(target_os = "linux")]
fn second_after(name: &str) -> Sample {
    let groups = rust("first") + &rust_with("second", ", recipes: [wait]");
    let config = [
        ("boundaries/rust.yaml", &*boundary(&groups)),
        ("recipes/wait.yaml", &*until(name)),
    ];
    let sample = workspace_of(&config, &[("first", 0, 1), ("second", 2, 1)]);
    sample.machine("cpu=4");
    sample
}

/// The worker of `first` dies while its build script still runs. Nothing else of the run builds
/// until that script is gone, and then the next build does. `second` starts only once the script
/// runs, so `first` has the turn.
#[cfg(target_os = "linux")]
#[test]
fn a_build_that_outlives_its_worker_keeps_the_next_one_waiting() {
    if guard_off() {
        return;
    }
    let sample = second_after("alive");
    let root = sample.dir.path();
    let script = r#"fn main() {
    let read = |pid: u32, what: &str| std::fs::read_to_string(format!("/proc/{pid}/{what}")).unwrap();
    let mut worker = std::process::id();
    while read(worker, "comm").trim() != "fastgate" {
        let stat = read(worker, "stat");
        worker = stat.rsplit(") ").next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    }
    std::fs::write("../alive", "0").unwrap();
    // `second` stands in line after this.
    std::thread::sleep(std::time::Duration::from_secs(2));
    std::process::Command::new("kill").args(["-9", &worker.to_string()]).status().unwrap();
    for _ in 0..200 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        std::fs::write("../alive.new", now.as_secs_f64().to_string()).unwrap();
        std::fs::rename("../alive.new", "../alive").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}"#;
    write(root, "first/build.rs", script);
    let args = [
        "run",
        "rust.first",
        "rust.second",
        "--json",
        "--no-fail-fast",
    ];
    let home = sample.home.path().join("fastgate");
    let (doc, exit) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, RUN_MEMORY]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(target(&doc, "rust.second")["status"], "passed", "{doc}");
    let alive = fs::read_to_string(root.join("alive")).expect("the script outlived its worker");
    let alive: f64 = alive.parse().expect("a time");
    let jobs = spans(root, "build-times");
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert!(
        jobs.iter().all(|job| job.from > alive),
        "alive at {alive}: {jobs:?}"
    );
}

/// A test program with a harness of its own, which notes when it was asked for its one case and
/// takes a second and a half to answer.
const LISTS_SLOWLY: &str = r##"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--list") {
        timed("case-times", 1500);
        if !args.iter().any(|arg| arg == "--ignored") {
            println!("only: test");
        }
        return;
    }
    let at = args.iter().position(|arg| arg == "--logfile").unwrap();
    let mut log = std::fs::File::create(&args[at + 1]).unwrap();
    write!(log, "\nrunning 1 test\ntest only ... ok\n\ntest result: ok. 1 passed; 0 failed; \
        0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n").unwrap();
}
"##;

/// Asking a test program for its cases starts that program, so it takes a case's memory, also once
/// its check's own build is over and another one could use all the memory. In 8 GiB a build of
/// three jobs leaves room for one listing, so the two listings of `lists` beside it would not fit.
#[test]
fn a_program_that_lists_its_cases_shares_the_memory_with_the_build_beside_it() {
    if guard_off() {
        return;
    }
    let sample = workspace(
        &(rust("lists") + &rust("late")),
        &[("lists", 0, 0), ("late", 24, 1)],
    );
    let root = sample.dir.path();
    own_harness(root, "lists");
    write(
        root,
        "lists/tests/cases.rs",
        &format!("{TIMED}{LISTS_SLOWLY}"),
    );
    gate(&sample, "8GiB");
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert!(
        cases.iter().any(|case| case.package == "lists"),
        "{cases:?}"
    );
    let most = most_held(&jobs, &cases);
    assert!(most <= 8.0, "{most} GiB of 8: {jobs:?}, {cases:?}");
}

/// The build script of `stuck` never ends, so its check runs out of time while the cases of `many`
/// wait for the memory that build holds. They go on once it is gone.
#[test]
fn a_build_that_is_stopped_gives_its_memory_to_the_cases_that_wait() {
    if guard_off() {
        return;
    }
    let groups = rust_with("stuck", ", limit: 6s, parallel: true") + &rust("many");
    let sample = workspace(&groups, &[("stuck", 0, 1), ("many", 0, 40)]);
    let root = sample.dir.path();
    let sleeps = "fn main() { std::thread::sleep(std::time::Duration::from_secs(600)); }";
    write(root, "stuck/build.rs", sleeps);
    let words = [
        "run",
        "--only",
        "tests",
        "--json",
        "--set",
        "checks.fail-fast=false",
    ];
    let limits = ["--max-threads", "8", "--max-memory", "6GiB"];
    let args = [&words[..], &limits[..]].concat();
    let home = sample.home.path().join("fastgate");
    let (doc, exit) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, LIGHT_JOBS]);
    assert_ne!(exit, 0, "{doc}");
    assert!(
        doc.to_string().contains("`rust.stuck`"),
        "its stop names it: {doc}"
    );
    assert_eq!(spans(root, "case-times").len(), 40, "{doc}");
}

/// The build script of `first` leaves a process of its own session behind, which would still take
/// memory. The run ends it before the next build starts.
#[cfg(target_os = "linux")]
#[test]
fn what_a_build_leaves_behind_is_gone_before_the_next_one_starts() {
    if guard_off() {
        return;
    }
    let sample = second_after("left");
    let root = sample.dir.path();
    let script = r#"fn main() {
    let loops = "i=0; while [ $i -lt 1500 ]; do date +%s.%N > ../left.new; mv ../left.new ../left; \
        sleep 0.02; i=$((i + 1)); done";
    let quiet = std::process::Stdio::null;
    std::process::Command::new("setsid").args(["sh", "-c", loops])
        .stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn().unwrap();
    // `second` stands in line after this.
    std::thread::sleep(std::time::Duration::from_secs(2));
}"#;
    write(root, "first/build.rs", script);
    let args = [
        "run",
        "rust.first",
        "rust.second",
        "--json",
        "--no-fail-fast",
    ];
    let home = sample.home.path().join("fastgate");
    let (doc, _) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, RUN_MEMORY]);
    assert_eq!(target(&doc, "rust.second")["status"], "passed", "{doc}");
    let left = fs::read_to_string(root.join("left")).expect("the helper ran");
    let left: f64 = left.trim().parse().expect("a time");
    let jobs = spans(root, "build-times");
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert!(
        jobs.iter().all(|job| job.from > left),
        "alive until {left}: {jobs:?}"
    );
}

/// A check beside containers gets its first width from the CPU that its past runs used. The first
/// run here hardly used the CPU, because its build scripts sleep. That says nothing about
/// what the next build can use.
#[test]
fn a_build_is_wide_after_a_run_that_used_little_cpu() {
    let rust = beside_a_peer(
        &rust_with("service", ", container-images: ['db:1']"),
        "true",
    );
    let sample = workspace_of(&[("boundaries/rust.yaml", &rust)], &[("service", 8, 1)]);
    sample.machine("cpu=4");
    let root = sample.dir.path();
    run(&sample, &["rust.service"]);
    fs::remove_file(root.join("build-times")).expect("the first build ran");
    fs::remove_dir_all(root.join("target-service")).expect("the first build's output");
    run(&sample, &["rust.service", "rust.peer"]);
    let jobs = spans(root, "build-times");
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (8, MACHINE), "{jobs:?}");
}
