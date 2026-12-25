//! A run of one Rust target takes the threads, and their memory, that a peer gives back.

use super::*;
use crate::common::busy::until_beside;
use crate::queue::{Bg, held::hold_script};
use fastgate_base::test_wait::{HUNG, LOOK};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A run of one Rust target of `cases` cases beside [`a_peer_that_ends`] once the first case is
/// done. From then on each case goes on until four have run at once. Gives the cases that ran and
/// when the peer was let go.
fn beside_a_peer_that_ends(cases: usize, settings: &[(&str, &str)]) -> (Vec<Span>, f64) {
    let sample = workspace(&rust("big"), &[("big", 0, cases)]);
    let (_, ended) = a_peer_that_ends(&sample, ("case-times", 4), settings);
    (spans(sample.dir.path(), "case-times"), ended)
}

/// A run of `big` in `sample` that starts while `peer` holds eleven of the twelve threads, with the
/// memory `settings` give it. `peer` ends once `begun` tells of the first work that is done. Gives
/// the run's report and when `peer` was let go.
///
/// From then on each piece of that work goes on until `wide` of them have run at once, so how soon the
/// run gets wider on a busy machine decides nothing. With 0 none waits for another.
fn a_peer_that_ends(
    sample: &Sample,
    begun: (&str, usize),
    settings: &[(&str, &str)],
) -> (Value, f64) {
    a_peer_that_ends_beside(sample, begun, &[], settings)
}

/// [`a_peer_that_ends`] beside a run with the words `more`.
fn a_peer_that_ends_beside(
    sample: &Sample,
    (begun, wide): (&str, usize),
    more: &[&str],
    settings: &[(&str, &str)],
) -> (Value, f64) {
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
    let peer = Bg::held(sample, &args, &[FIXED_QUEUE]);
    let mut run = sample.kept_command();
    let mut run = run
        .env(FIXED_QUEUE.0, FIXED_QUEUE.1)
        .envs(settings.iter().copied())
        .args(["run", "big", "--json"])
        .args(more)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the run starts");
    until_beside(&mut run, "the first of them", || root.join(begun).exists());
    // Both come first, because the peer's threads are free before its last process has ended.
    let ended = now();
    if wide > 0 {
        write(root, &format!("{begun}.wide"), &wide.to_string());
    }
    drop(peer);
    let output = run.wait_with_output().expect("the run ends");
    let (doc, exit) = crate::common::document(&output);
    assert_eq!(exit, 0, "{doc}");
    (doc, ended)
}

/// The memory of one compiler job for the thread that a run starts with, and for each it takes later.
const JOB_MEMORY: [(&str, &str); 2] = [
    ("FG_TEST_COLD_MEMORY_MIB", "2048"),
    ("FG_TEST_THREAD_MEMORY_MIB", "2048"),
];

/// The build scripts of `sample` that ran, with how many ran at once before and after `peer` ended.
fn a_build_beside_a_peer(sample: &Sample, wide: usize) -> (Value, usize, usize, Vec<Span>) {
    let (doc, ended) = a_peer_that_ends(sample, ("build-times", wide), &JOB_MEMORY);
    let jobs = spans(sample.dir.path(), "build-times");
    let before: Vec<_> = jobs.iter().filter(|job| job.to < ended).cloned().collect();
    (doc, most(&before, 0.0), most(&jobs, ended), jobs)
}

/// The three cases of `early` go on until `late` builds, whose recipe ends once all of them run. 9 GiB
/// fund three compiler jobs, or two beside those cases. The build gets its third as they end.
#[test]
fn a_build_starts_beside_cases_that_wait_and_grows_as_they_end() {
    if guard_off() {
        return;
    }
    let config = format!(
        "{}{}needs = ['wait']\n[step.wait]\ncommand = ['sh', '-c', \
        'until [ -e 0 ] && [ -e 1 ] && [ -e 2 ]; do sleep 0.05; done']\n",
        rust("early"),
        rust("late")
    );
    let sample = workspace(&config, &[("early", 0, 3), ("late", 8, 1)]);
    let root = sample.dir.path();
    cases_wait_for_builds(root, "early", ("late", 8));
    let lib = fs::read_to_string(root.join("early/src/lib.rs")).expect("a source");
    let begun = |lib: String, n| {
        let from = format!("fn case{n}() {{");
        lib.replace(
            &from,
            &format!("{from} std::fs::write(\"../{n}\", \"\").unwrap();"),
        )
    };
    write(root, "early/src/lib.rs", &(0..3).fold(lib, begun));
    let doc = gate(&sample, "9GiB");
    let told = &target(&doc["rungs"][2]["details"], "late")["compiler_jobs"];
    assert_eq!((&told["start"], &told["most"]), (&2.into(), &3.into()));
    let (jobs, cases) = (spans(root, "build-times"), spans(root, "case-times"));
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (8, 3), "{jobs:?}");
    assert!(most_held(&jobs, &cases) <= 9.0, "{jobs:?}, {cases:?}");
}

/// A project that asks for fewer compiler jobs than the run has threads by then gets those.
#[test]
fn a_build_grows_no_further_than_the_job_count_of_the_project() {
    if guard_off() {
        return;
    }
    let config = format!("{}[target.big.env]\nCARGO_BUILD_JOBS = '3'\n", rust("big"));
    let sample = workspace(&config, &[("big", 12, 1)]);
    let (_, before, after, jobs) = a_build_beside_a_peer(&sample, 3);
    assert_eq!((jobs.len(), before, after), (12, 1, 3), "{jobs:?}");
}

/// Cargo starts on the one thread that is free. Its build takes the others while it runs, as cases
/// do, and the report says how wide it was. The words of `wrap` start before Cargo and can close every
/// descriptor they do not know. The build grows all the same, and no compiler warns of a jobserver
/// that it cannot reach.
#[test]
fn a_build_grows_behind_a_wrap_that_closes_descriptors() {
    if guard_off() {
        return;
    }
    let config = format!(
        "{}wrap = ['bash', '-c', 'for n in {{3..20}}; do exec {{n}}>&-; done; exec \"$@\"', 'bash']\n",
        rust("big")
    );
    let sample = workspace(&config, &[("big", 20, 1)]);
    let (doc, before, after, jobs) = a_build_beside_a_peer(&sample, 4);
    assert_eq!((jobs.len(), before), (20, 1), "{jobs:?}");
    assert!((4..=12).contains(&after), "{after} at once: {jobs:?}");
    let told = &target(&doc, "big")["compiler_jobs"];
    assert_eq!(told["start"], 1, "{doc}");
    let widest = told["most"].as_u64();
    assert!(widest >= Some(after as u64), "{after}: {doc}");
    let log = target(&doc, "big")["log"].as_str().expect("a log");
    let log = std::fs::read_to_string(log).expect("the target's log");
    assert!(!log.contains("jobserver"), "{log}");
}

/// A run that uses no stored pass looks up none, so nobody asked where the `wrap` leads. The build asks once, and only when it could still get wider. The `wrap` then finds the
/// variables that it finds for the build, also those that a target inherits.
#[test]
fn a_build_that_starts_narrow_asks_where_its_wrap_leads() {
    if guard_off() {
        return;
    }
    let asked = |sample: &Sample| {
        let asked = fs::read_to_string(sample.dir.path().join("asked"));
        asked.unwrap_or_default().lines().count()
    };
    let config = format!(
        "{}wrap = ['bash', '-c', 'case \"$*\" in *__fastgate-inside*) echo >> asked;; esac; \
        [ \"$LEADS\" = here ] || exit 1; exec \"$@\"', 'bash']\n",
        rust("big")
    );
    let strict = "[cache]\nenv-mode = 'strict'\npass-env = ['LEADS']\n";
    let inherits = "[cache]\nenv-mode = 'inherit'\n";
    let leads = ("LEADS", "here");
    for (more, mode) in [(&["--no-cache"][..], strict), (&["--no-cache"], inherits)] {
        let sample = workspace(&format!("{mode}{config}"), &[("big", 14, 1)]);
        let settings = [&JOB_MEMORY[..], &[leads]].concat();
        let (doc, ended) = a_peer_that_ends_beside(&sample, ("build-times", 4), more, &settings);
        let jobs = spans(sample.dir.path(), "build-times");
        assert_eq!(jobs.len(), 14);
        let after = most(&jobs, ended);
        assert!(
            (4..=12).contains(&after),
            "{more:?}: {after} at once: {doc}"
        );
        assert_eq!(asked(&sample), 1, "{more:?}");
    }
    let sample = workspace(&format!("{inherits}{config}"), &[("big", 12, 1)]);
    let mut run = sample.kept_command();
    let run = run
        .envs([FIXED_QUEUE, leads])
        .env("FG_TEST_COLD_MEMORY_MIB", "24576")
        .args(["run", "big", "--json", "--no-cache"]);
    let (doc, exit) = crate::common::document(&run.output().expect("the run ends"));
    assert_eq!(exit, 0, "{doc}");
    let told = &target(&doc, "big")["compiler_jobs"];
    let all = (&12.into(), &12.into());
    assert_eq!((&told["start"], &told["most"]), all, "{doc}");
    assert_eq!(asked(&sample), 0, "it had all its jobs from the start");
}

/// A job count that the words of `wrap` set is the build's own, so it does not grow. One that is the
/// same as the build starts with is no other.
#[test]
fn a_build_keeps_the_job_count_that_its_wrap_sets() {
    if guard_off() {
        return;
    }
    let config = format!("{}wrap = ['env', 'CARGO_BUILD_JOBS=1']\n", rust("big"));
    let sample = workspace(&config, &[("big", 4, 1)]);
    let (.., jobs) = a_build_beside_a_peer(&sample, 0);
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (4, 1), "{jobs:?}");
}

/// A `wrap` that leads to another machine or into a container does not find fastgate's own program
/// there. Cargo then starts by itself, with the jobs that the run had, also when only the build asks.
#[test]
fn a_build_starts_behind_a_wrap_that_does_not_find_fastgate() {
    if guard_off() {
        return;
    }
    let config = format!(
        "{}wrap = ['bash', '-c', 'case \"$*\" in *__fastgate*) exit 1;; esac; exec \"$@\"', 'bash']\n",
        rust("big")
    );
    for more in [&[][..], &["--no-cache"]] {
        let sample = workspace(&config, &[("big", 4, 1)]);
        let (doc, _) = a_peer_that_ends_beside(&sample, ("build-times", 0), more, &JOB_MEMORY);
        let jobs = spans(sample.dir.path(), "build-times");
        assert_eq!((jobs.len(), most(&jobs, 0.0)), (4, 1), "{jobs:?}");
        let told = &target(&doc, "big")["compiler_jobs"];
        assert_eq!((&told["start"], &told["most"]), (&1.into(), &1.into()));
    }
}

/// What the command `argv` prints that starts with the words of `opened` before its own, after bash
/// ran `before`, as a `wrap` does.
fn behind(before: &str, opened: &[&str], argv: &[&str]) -> String {
    let ran = std::process::Command::new("/bin/bash")
        .args(["-c", &format!("{before}\nexec \"$@\""), "wrap"])
        .args(opened)
        .args(argv)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("bash");
    assert!(ran.status.success() && ran.stderr.is_empty(), "{ran:?}");
    String::from_utf8(ran.stdout).expect("text")
}

/// fastgate's own program opens the pipe and becomes Cargo, which finds every variable as the `wrap`
/// left it. It has the pipe open only when it is told so.
#[test]
fn cargo_gets_the_pipe_and_else_what_its_wrap_gives_it() {
    let dir = tempfile::tempdir().expect("a folder");
    let folder = dir.path().join("a=b");
    fs::create_dir(&folder).expect("a folder");
    let cat = folder.join("cat");
    std::os::unix::fs::symlink("/bin/cat", &cat).expect("a link");
    let pipe = dir.path().join("the pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.expect("mkfifo").success());
    let none = dir.path().join("none");
    let program = env!("CARGO_BIN_EXE_fastgate");
    let [cat, pipe, none] = [&cat, &pipe, &none].map(|path| path.to_str().expect("text"));
    for (before, at, grows) in [
        ("", pipe, true),
        ("unset PATH PWD OLDPWD SHLVL", pipe, true),
        ("cd /usr; cd /; exec 8</dev/null", pipe, true),
        (
            "export PWD=$'/no\\nne' OLDPWD= SHLVL=7 FOO=$'a\\nPWD=/x'",
            pipe,
            true,
        ),
        ("export CARGO_MAKEFLAGS=-k", pipe, true),
        ("export CARGO_BUILD_JOBS=2", pipe, false),
        ("export MAKEFLAGS=-j2", pipe, false),
        ("", none, false),
    ] {
        let opened = [program, "__fastgate-jobs", at, "2"];
        let env = |opened: &[&str]| -> Vec<String> {
            let env = behind(before, opened, &[cat, "/proc/self/environ"]);
            // Bash names there what it starts.
            let env = env
                .split_terminator('\0')
                .filter(|set| !set.starts_with("_="));
            let mut env: Vec<_> = env.map(str::to_owned).collect();
            env.sort_unstable();
            env
        };
        let mut wanted = env(&[]);
        wanted.retain(|set| {
            !set.starts_with("CARGO_BUILD_JOBS=") && !(grows && set.starts_with("CARGO_MAKEFLAGS="))
        });
        wanted.push("CARGO_BUILD_JOBS=2".to_owned());
        let mut found = env(&opened);
        let told = found.iter().position(|set| set.contains("--jobserver"));
        assert_eq!(told.is_some(), grows, "{before} {at}: {found:?}");
        if let Some(told) = told {
            let told = found.remove(told);
            let (flags, auth) = told
                .rsplit_once(" --jobserver-auth=")
                .expect("a descriptor");
            let own = if before.contains("FLAGS=-k") {
                "-k -j"
            } else {
                "-j"
            };
            assert!(
                flags.starts_with(&format!("CARGO_MAKEFLAGS={own} --job")),
                "{told}"
            );
            let fd = auth.split(',').next().expect("a number");
            let open = behind(
                before,
                &opened,
                &["/bin/readlink", &format!("/proc/self/fd/{fd}")],
            );
            assert_eq!(open.trim_end(), pipe, "{before}");
        }
        wanted.sort_unstable();
        assert_eq!(found, wanted, "{before} {at}");
    }
}

/// A focused run has one target and so no coordinator. It starts on the one thread its peer leaves
/// free, and its cases take the others within seconds once the peer is gone.
#[test]
fn a_run_of_one_target_takes_the_threads_a_peer_gives_back() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(60, &[("FG_TEST_COLD_MEMORY_MIB", "12288")]);
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    // A short case can end before the eighth has started.
    let after = most(&cases, ended);
    assert!(
        (4..=8).contains(&after),
        "12 GiB hold 8 cases of 1.5, not {after}: {cases:?}"
    );
}

/// Nothing measured it, so it starts with the memory for its one thread. Each thread it takes later
/// brings its memory along, or its cases would stay as narrow as the run started.
#[test]
fn the_threads_a_run_takes_later_bring_their_memory() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(
        60,
        &[
            ("FG_TEST_COLD_MEMORY_MIB", "2048"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
        ],
    );
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    // On twelve threads the rest takes little more than a second.
    let after = most(&cases, ended);
    assert!(after >= 4, "{after} at once: {cases:?}");
}

/// When each case that runs now started.
fn starts(root: &Path) -> impl Iterator<Item = f64> {
    let running = fs::read_dir(root.join("case-times.running"));
    let running = running.into_iter().flatten().flatten();
    running.filter_map(|case| fs::read_to_string(case.path()).ok()?.parse().ok())
}

fn now() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.expect("a clock").as_secs_f64()
}

/// The kernel has the higher limit before the run may use it, and systemd can take its time to say
/// so. The cases that start meanwhile start as always. When the answer comes too late for the run to
/// take the memory, the run hears it at its next look, and its cases then spread out, also when
/// systemd is slow with every answer after the first.
#[test]
fn cases_start_while_the_limit_of_their_run_goes_up() {
    if guard_off() {
        return;
    }
    let slow = [
        (".slice", 1_000, 0),
        (".scope", 1_000, 0),
        (".slice", 2_500, 300),
    ];
    for (unit, held_ms, later_ms) in slow {
        let sample = workspace(&rust("big"), &[("big", 0, 80)]);
        let root = sample.dir.path().to_owned();
        let late = later_ms > 0;
        let held = Arc::new(Mutex::new(None));
        let set = held.clone();
        let raise = Rule::on("SetUnitProperties")
            .and(move |call| call.first.as_ref().is_some_and(|name| name.ends_with(unit)))
            .after(move |_| {
                let mut first = set.lock().unwrap();
                if first.is_some() {
                    return std::thread::sleep(Duration::from_millis(later_ms));
                }
                let from = now();
                std::thread::sleep(Duration::from_millis(held_ms));
                let begun = Instant::now();
                while !starts(&root).any(|start| start >= from) && begun.elapsed() < HUNG {
                    std::thread::sleep(LOOK);
                }
                *first = Some((from, now()));
                if late {
                    write(&root, "case-times.wide", "4");
                }
            });
        let bus = FakeSystemd::start(vec![raise]).expect("fake bus");
        let memory = [
            ("FG_TEST_COLD_MEMORY_MIB", "2048"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
        ];
        let settings: Vec<_> = memory.into_iter().chain(bus.env()).collect();
        a_peer_that_ends(&sample, ("case-times", 0), &settings);
        let cases = spans(sample.dir.path(), "case-times");
        assert_eq!(cases.len(), 80, "{unit} {held_ms} ms: {cases:?}");
        let (from, to) = held.lock().unwrap().expect("a raised limit");
        assert!(
            cases.iter().any(|case| (from..to).contains(&case.from)),
            "{unit} {held_ms} ms, {from} to {to}: {cases:?}"
        );
        if late {
            let after = most(&cases, to);
            assert!(after >= 4, "{after} at once after {to}: {cases:?}");
        }
    }
}
