//! A Cargo build takes the whole run's threads, whatever started beside it, and one build of a
//! run goes at a time. The kernel shares the cores: a build's processes have a lower priority than
//! the test cases. The fixtures count the jobs that really ran, from build scripts that log their
//! spans, not the job count a build was started with.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{
    FIXED_QUEUE, LIGHT_JOBS, RUN_MEMORY, Sample, fixture, guard_off, target, write,
};
use crate::queue::{Bg, held::hold_script};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// The threads of the run's share.
const SHARE: usize = 4;

/// Appends a line to `$file` in the workspace: when it started, when it ended, its package, and its
/// own priority (0 is normal, more is lower), around a sleep of `$millis`.
const TIMED: &str = r#"
fn timed(file: &str, millis: u64) {
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let start = now();
    std::thread::sleep(std::time::Duration::from_millis(millis));
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let nice = stat.rsplit(") ").next().and_then(|rest| rest.split(' ').nth(16)).unwrap_or("0");
    let line = format!("{start} {} {} {nice}\n", now(), env!("CARGO_PKG_NAME"));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(file);
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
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

/// A workspace whose `targets`, each a package with `cases` cases of 300 ms, also depend on `slow`
/// crates of their own, `<target>-s1` and on, whose build scripts hold a job for a second each.
fn workspace(config: &str, targets: &[(&str, usize, usize)]) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "fastgate.toml", &crate::common::bounded(config));
    let mut crates: Vec<(String, String, String)> = Vec::new();
    for (name, slow, cases) in targets {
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

/// A Rust target of the package `name`, with its output in a folder of its own.
fn rust(name: &str) -> String {
    format!(
        "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\ntarget-dir = 'target-{name}'\n"
    )
}

fn run(sample: &Sample, targets: &[&str]) -> Value {
    let args = [&["run"], targets, &["--json", "--no-fail-fast"]].concat();
    let home = sample.home.path().join("fastgate");
    let (doc, exit) =
        fixture::run_json(sample.dir.path(), &home, &args, &[FIXED_QUEUE, RUN_MEMORY]);
    let logs = || {
        let rows = doc["targets"].as_array().into_iter().flatten();
        let read = |row: &Value| fs::read_to_string(row["log"].as_str()?).ok();
        rows.filter_map(read).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(exit, 0, "{doc}\n{}", logs());
    doc
}

/// A gate over every target with eight threads and `memory`.
fn gate(sample: &Sample, memory: &str) {
    let limits = ["--max-threads", "8", "--max-memory", memory];
    let args = [&["gate", "--test-all", "--json"], &limits[..]].concat();
    let home = sample.home.path().join("fastgate");
    let settings = [FIXED_QUEUE, LIGHT_JOBS];
    let (doc, exit) = fixture::run_json(sample.dir.path(), &home, &args, &settings);
    assert_eq!(exit, 0, "{doc}");
}

/// `peer` has half the threads until six build jobs ended. Once it is done nothing else can use
/// the cores, so the build that started beside it runs on all of them.
#[test]
fn a_build_goes_on_at_the_runs_full_width_when_its_neighbours_end() {
    let config = format!(
        "[share]\ncpu = '4'\n{}[target.peer]\nrunner = 'command'\nthreads = 2\n\
        command = ['sh', '-c', 'i=0; \
        while [ \"$(cat build-times 2>/dev/null | wc -l)\" -lt 6 ] && [ $i -lt 600 ]; do \
        sleep 0.1; i=$((i + 1)); done; date +%s.%N > peer-ended']\n",
        rust("big")
    );
    let sample = workspace(&config, &[("big", 30, 1)]);
    let root = sample.dir.path();
    run(&sample, &["big", "peer"]);
    let jobs = spans(root, "build-times");
    let ended = fs::read_to_string(root.join("peer-ended")).expect("peer ran");
    let ended: f64 = ended.trim().parse().expect("a time");
    let first = jobs.iter().map(|job| job.from).fold(f64::MAX, f64::min);
    assert!(first < ended, "the build started beside peer: {jobs:?}");
    assert_eq!(most(&jobs, ended), SHARE, "peer ended at {ended}: {jobs:?}");
}

/// `alpha` and `beta` write folders of their own, so no lock of Cargo's keeps them apart. The run
/// still builds them one after the other, each on all of its threads, so the compilers never pass
/// what one build was given.
#[test]
fn builds_of_one_run_take_turns_and_each_gets_the_full_width() {
    let config = format!("[share]\ncpu = '4'\n{}{}", rust("alpha"), rust("beta"));
    let sample = workspace(&config, &[("alpha", 16, 1), ("beta", 16, 1)]);
    run(&sample, &["alpha", "beta"]);
    let jobs = spans(sample.dir.path(), "build-times");
    let of = |name: &str| -> Vec<Span> {
        let own = jobs.iter().filter(|job| job.package.starts_with(name));
        own.cloned().collect()
    };
    let (alpha, beta) = (of("alpha"), of("beta"));
    assert_eq!((alpha.len(), beta.len()), (16, 16), "{jobs:?}");
    let widths = (most(&alpha, 0.0), most(&beta, 0.0));
    assert_eq!(widths, (SHARE, SHARE), "{jobs:?}");
    assert_eq!(most(&jobs, 0.0), SHARE, "one build at a time: {jobs:?}");
}

/// 9 GiB fund three compiler jobs of 2 GiB and room for a case of 1.5 GiB, over every build of the
/// run together.
#[test]
fn the_builds_of_a_gate_stay_within_the_jobs_its_memory_funds() {
    if guard_off() {
        return;
    }
    let sample = workspace(
        &format!("{}{}", rust("alpha"), rust("beta")),
        &[("alpha", 8, 1), ("beta", 8, 1)],
    );
    let root = sample.dir.path();
    gate(&sample, "9GiB");
    let jobs = spans(root, "build-times");
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (16, 3), "{jobs:?}");
}

/// A case takes 1.5 GiB and a compiler job 2 GiB of one amount of memory, whichever of them
/// started first. The cases of `early` run while `late` builds, and together they fit in it.
#[test]
fn a_build_and_the_cases_beside_it_share_one_amount_of_memory() {
    if guard_off() {
        return;
    }
    let sample = workspace(
        &format!("{}{}", rust("early"), rust("late")),
        &[("early", 0, 24), ("late", 24, 1)],
    );
    let root = sample.dir.path();
    gate(&sample, "9GiB");
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    let most = most_held(&jobs, &cases);
    assert!(most <= 9.0, "{most} GiB of 9: {jobs:?}, {cases:?}");
}

/// A plain run's builds start no more jobs than its memory funds. Its cases keep the run's threads,
/// because each one is charged no more than its thread's part of that memory.
#[test]
fn a_plain_runs_memory_narrows_its_builds_and_not_its_cases() {
    if guard_off() {
        return;
    }
    let config = format!("[share]\ncpu = '4'\nmemory = '4GiB'\n{}", rust("big"));
    let sample = workspace(&config, &[("big", 8, 8)]);
    let root = sample.dir.path();
    run(&sample, &["big"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (8, 1), "{jobs:?}");
    assert_eq!((cases.len(), most(&cases, 0.0)), (8, SHARE), "{cases:?}");
}

/// A project may cap its runs below the size one compiler job is charged. A small build takes far
/// less than that, so such a run still builds, one job at a time.
#[test]
fn a_plain_run_with_less_memory_than_one_compiler_job_still_builds() {
    if guard_off() {
        return;
    }
    let config = format!("[share]\ncpu = '4'\nmemory = '1GiB'\n{}", rust("big"));
    let sample = workspace(&config, &[("big", 3, 3)]);
    let root = sample.dir.path();
    run(&sample, &["big"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (3, 1), "{jobs:?}");
    assert_eq!((cases.len(), most(&cases, 0.0)), (3, 3), "{cases:?}");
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
        &format!("{}{}", rust("early"), rust("late")),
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
/// memory and run on the slots `docs` lends. The doctest call must not hold the memory those cases
/// wait for while it waits for the slots they hold.
#[test]
fn a_doctest_call_and_the_cases_on_its_targets_slots_never_wait_for_each_other() {
    if guard_off() {
        return;
    }
    let config = format!("{}{}timeout = '30s'\n", rust("busy"), rust("docs"));
    let sample = workspace(&config, &[("busy", 0, 0), ("docs", 0, 0)]);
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

/// The build of `long` takes longer than `short` may take in all. Waiting for its turn is not a
/// part of `short`'s own time.
#[test]
fn a_target_that_waits_for_its_turn_to_build_keeps_its_time_limit() {
    let config = format!(
        "[share]\ncpu = '4'\n{}{}timeout = '8s'\n",
        rust("long"),
        rust("short")
    );
    let sample = workspace(&config, &[("long", 88, 1), ("short", 1, 1)]);
    run(&sample, &["long", "short"]);
}

/// Only the compile call is wide. `big` may use two threads for its cases, though it builds with
/// all of the run's.
#[test]
fn a_wide_build_leaves_the_targets_own_cap_to_its_cases() {
    let config = format!("[share]\ncpu = '4'\n{}threads = 2\n", rust("big"));
    let sample = workspace(&config, &[("big", 16, 12)]);
    let root = sample.dir.path();
    run(&sample, &["big"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!(most(&cases, 0.0), 2, "{cases:?}");
    assert_eq!(most(&jobs, 0.0), SHARE, "{jobs:?}");
}

/// A project that asks for fewer compiler jobs than the run has threads gets what it asked for.
#[test]
fn a_smaller_job_count_of_the_project_stays() {
    let config = format!(
        "[share]\ncpu = '4'\n{}[target.big.env]\nCARGO_BUILD_JOBS = '3'\n",
        rust("big")
    );
    let sample = workspace(&config, &[("big", 9, 1)]);
    run(&sample, &["big"]);
    let jobs = spans(sample.dir.path(), "build-times");
    assert_eq!(most(&jobs, 0.0), 3, "{jobs:?}");
}

/// `early` has nothing slow to build, and its cases run while `late` still builds. `late` starts
/// second, because it waits for a step, so its long build does not go first.
#[test]
fn cases_that_are_built_run_while_another_build_goes_on() {
    let config = format!(
        "[share]\ncpu = '4'\n[step.wait]\ncommand = ['sleep', '2']\n{}{}needs = ['wait']\n",
        rust("early"),
        rust("late")
    );
    let sample = workspace(&config, &[("early", 0, 120), ("late", 48, 1)]);
    let root = sample.dir.path();
    run(&sample, &["early", "late"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    let first = jobs.iter().map(|job| job.from).fold(f64::MAX, f64::min);
    let last = jobs.iter().map(|job| job.to).fold(0.0, f64::max);
    let beside = |case: &&Span| case.package == "early" && first < case.from && case.to < last;
    assert!(
        cases.iter().filter(beside).count() >= 4,
        "jobs from {first} to {last}, cases: {cases:?}"
    );
}

/// Only what builds steps back. A case, and the binary Cargo built for it, keep their priority.
#[cfg(target_os = "linux")]
#[test]
fn a_build_has_a_lower_priority_than_the_cases() {
    let config = format!("[share]\ncpu = '4'\n{}", rust("big"));
    let sample = workspace(&config, &[("big", 2, 2)]);
    let root = sample.dir.path();
    let own = rustix::process::nice(0).expect("this test's own priority");
    run(&sample, &["big"]);
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert!(
        jobs.len() == 2 && jobs.iter().all(|job| job.nice > own),
        "started from {own}: {jobs:?}"
    );
    assert!(
        cases.len() == 2 && cases.iter().all(|case| case.nice == own),
        "started from {own}: {cases:?}"
    );
}

/// A build script may start as many processes as Cargo tells it to. They step back with it, and
/// Cargo tells it the jobs that the build itself has.
#[cfg(target_os = "linux")]
#[test]
fn what_a_build_script_starts_has_the_builds_width_and_priority() {
    let config = format!("[share]\ncpu = '4'\n{}", rust("big"));
    let sample = workspace(&config, &[("big", 0, 1)]);
    let root = sample.dir.path();
    let script = r#"fn main() {
    let jobs: usize = std::env::var("NUM_JOBS").unwrap().parse().unwrap();
    let log = "read -r stat < /proc/self/stat; set -- ${stat##*) }; shift 16; echo $1 >> ../fanned";
    let start = |_| std::process::Command::new("sh").args(["-c", log]).spawn().unwrap();
    let started: Vec<_> = (0..jobs).map(start).collect();
    for mut one in started {
        assert!(one.wait().unwrap().success());
    }
}"#;
    write(root, "big/build.rs", script);
    let own = rustix::process::nice(0).expect("this test's own priority");
    run(&sample, &["big"]);
    let fanned = fs::read_to_string(root.join("fanned")).expect("the script ran");
    let nice: Vec<i32> = fanned
        .lines()
        .map(|n| n.parse().expect("a priority"))
        .collect();
    assert_eq!(nice.len(), SHARE, "{nice:?}");
    assert!(nice.iter().all(|nice| *nice > own), "from {own}: {nice:?}");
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
    let config = format!(
        "[share]\ncpu = '4'\n[step.wait]\ncommand = ['sh', '-c', 'until [ -e alive ]; do sleep 0.05; done']\n\
         {}{}needs = ['wait']\n",
        rust("first"),
        rust("second")
    );
    let sample = workspace(&config, &[("first", 0, 1), ("second", 2, 1)]);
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
    let args = ["run", "first", "second", "--json", "--no-fail-fast"];
    let home = sample.home.path().join("fastgate");
    let (doc, exit) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, RUN_MEMORY]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(target(&doc, "second")["status"], "passed", "{doc}");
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
/// its target's own build is over and another one could use all the memory. In 8 GiB a build of
/// three jobs leaves room for one listing, so the two listings of `lists` beside it would not fit.
#[test]
fn a_program_that_lists_its_cases_shares_the_memory_with_the_build_beside_it() {
    if guard_off() {
        return;
    }
    let sample = workspace(
        &format!("{}{}", rust("lists"), rust("late")),
        &[("lists", 0, 0), ("late", 24, 1)],
    );
    let root = sample.dir.path();
    let manifest = root.join("lists/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("the manifest");
    // Its build leaves this program out, so its cases are listed only once Cargo ended.
    text.push_str(
        "[features]\nprogram = []\n\
        [[bin]]\nname = 'program'\npath = 'src/program.rs'\nrequired-features = ['program']\n\
        [[test]]\nname = 'cases'\nharness = false\n",
    );
    fs::write(&manifest, text).expect("the manifest");
    write(root, "lists/src/program.rs", "fn main() {}\n");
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

/// The build script of `stuck` never ends, so its target runs out of time while the cases of `many`
/// wait for the memory that build holds. They go on once it is gone.
#[test]
fn a_build_that_is_stopped_gives_its_memory_to_the_cases_that_wait() {
    if guard_off() {
        return;
    }
    let config = format!(
        "{}timeout = '6s'\nthreads = 2\n{}",
        rust("stuck"),
        rust("many")
    );
    let sample = workspace(&config, &[("stuck", 0, 1), ("many", 0, 40)]);
    let root = sample.dir.path();
    let sleeps = "fn main() { std::thread::sleep(std::time::Duration::from_secs(600)); }";
    write(root, "stuck/build.rs", sleeps);
    let words = [
        "gate",
        "--test-all",
        "--json",
        "--set",
        "test.fail-fast=false",
    ];
    let limits = ["--max-threads", "8", "--max-memory", "6GiB"];
    let args = [&words[..], &limits[..]].concat();
    let home = sample.home.path().join("fastgate");
    let (doc, exit) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, LIGHT_JOBS]);
    assert_ne!(exit, 0, "{doc}");
    assert!(
        doc.to_string().contains("`stuck`"),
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
    let config = format!(
        "[share]\ncpu = '4'\n[step.wait]\ncommand = ['sh', '-c', 'until [ -e left ]; do sleep 0.05; done']\n\
         {}{}needs = ['wait']\n",
        rust("first"),
        rust("second")
    );
    let sample = workspace(&config, &[("first", 0, 1), ("second", 2, 1)]);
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
    let args = ["run", "first", "second", "--json", "--no-fail-fast"];
    let home = sample.home.path().join("fastgate");
    let (doc, _) = fixture::run_json(root, &home, &args, &[FIXED_QUEUE, RUN_MEMORY]);
    assert_eq!(target(&doc, "second")["status"], "passed", "{doc}");
    let left = fs::read_to_string(root.join("left")).expect("the helper ran");
    let left: f64 = left.trim().parse().expect("a time");
    let jobs = spans(root, "build-times");
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert!(
        jobs.iter().all(|job| job.from > left),
        "alive until {left}: {jobs:?}"
    );
}

/// A target beside a service, whose first width fastgate takes from the CPU its past runs used,
/// and `peer`, which could use every thread and runs until `ends`.
fn beside_a_service(ends: &str) -> String {
    format!(
        "[share]\ncpu = '4'\n{}container-images = ['db:1']\n\
        [target.peer]\nrunner = 'command'\nthreads = 4\n\
        command = ['sh', '-c', 'i=0; until {ends} || [ $i -ge 300 ]; do sleep 0.1; i=$((i + 1)); done']\n",
        rust("service")
    )
}

/// Its first run hardly used the CPU, because its build scripts sleep. That says nothing about
/// what the next build can use.
#[test]
fn a_build_is_wide_after_a_run_that_used_little_cpu() {
    let config = beside_a_service("true");
    let sample = workspace(&config, &[("service", 24, 1)]);
    let root = sample.dir.path();
    run(&sample, &["service"]);
    fs::remove_file(root.join("build-times")).expect("the first build ran");
    fs::remove_dir_all(root.join("target-service")).expect("the first build's output");
    run(&sample, &["service", "peer"]);
    let jobs = spans(root, "build-times");
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (24, SHARE), "{jobs:?}");
}

/// A run of one Rust target that starts while `peer` holds eleven of the twelve threads, with the
/// memory `settings` give it. `peer` ends once the first case is done. Gives the cases that ran and
/// when `peer` had ended.
#[cfg(target_os = "linux")]
fn beside_a_peer_that_ends(settings: &[(&str, &str)]) -> (Vec<Span>, f64) {
    let sample = workspace(&rust("big"), &[("big", 0, 60)]);
    let root = sample.dir.path();
    let args = [
        "queue",
        "exec",
        "--run",
        "peer",
        "--threads",
        "11",
        "--memory",
        "128MiB",
        "--",
        "/bin/bash",
        "-c",
        &hold_script(),
    ];
    let peer = Bg::held(&sample, &args, &[FIXED_QUEUE]);
    let mut run = sample.kept_command();
    let run = run
        .env(FIXED_QUEUE.0, FIXED_QUEUE.1)
        .envs(settings.iter().copied())
        .args(["run", "big", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the run starts");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !root.join("case-times").exists() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(peer);
    let ended = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock")
        .as_secs_f64();
    let output = run.wait_with_output().expect("the run ends");
    let (doc, exit) = crate::common::document(&output);
    assert_eq!(exit, 0, "{doc}");
    (spans(root, "case-times"), ended)
}

/// A focused run has one target and so no coordinator. It starts on the one thread its peer leaves
/// free, and its cases take the others within seconds once the peer is gone.
#[cfg(target_os = "linux")]
#[test]
fn a_run_of_one_target_takes_the_threads_a_peer_gives_back() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(&[("FG_TEST_COLD_MEMORY_MIB", "12288")]);
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    assert_eq!(
        most(&cases, ended + 2.0),
        8,
        "12 GiB hold 8 cases of 1.5: {cases:?}"
    );
}

/// Nothing measured it, so it starts with the memory for its one thread. Each thread it takes later
/// brings its memory along, or its cases would stay as narrow as the run started.
#[cfg(target_os = "linux")]
#[test]
fn the_threads_a_run_takes_later_bring_their_memory() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(&[
        ("FG_TEST_COLD_MEMORY_MIB", "2048"),
        ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
    ]);
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    // On twelve threads the rest takes little more than a second.
    let after = most(&cases, ended);
    assert!(after >= 4, "{after} at once: {cases:?}");
}
