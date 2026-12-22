//! A run's Rust targets start side by side, each capped by its `threads`, and the Cargo calls among
//! them take turns: a build on every thread of the run, a doctest pass on its target's own. A
//! target that is done gives its threads back while another still tests.

use super::rust_group::wide as run;
use super::rust_pool::{log, workspace};
use crate::common::{fixture, target};
use std::fs;
use std::path::Path;

/// The threads of the run's share, which the fixtures here ask for unless they say otherwise.
const SHARE: u32 = 4;

/// One Cargo call or case the fixture recorded: when it ran, how many threads it used, what it
/// was, and the packages it built or tested.
struct Span {
    from: f64,
    to: f64,
    threads: u32,
    kind: String,
    packages: Vec<String>,
}

/// A `cargo` that records, in `compiles`, when each `cargo test` call started and ended, the
/// compiler jobs it ran with, whether it built tests or ran doctests, and its packages by name.
fn compiles(tools: &Path) -> String {
    let log = tools.join("compiles");
    fs::write(&log, "").expect("compile log");
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = test ]; then
    kind=other
    packages=
    previous=
    for arg in "$@"; do
        case "$arg" in
            --no-run) kind=build ;;
            --doc) kind=doc ;;
        esac
        [ "$previous" = -p ] && packages="$packages,${{arg%%@*}}"
        previous=$arg
    done
    start=$(date +%s.%N)
    "$real" "$@"
    status=$?
    echo "$start $(date +%s.%N) ${{CARGO_BUILD_JOBS:-0}} $kind ${{packages#,}}" >> '{}'
    exit $status
fi
"#,
            log.display()
        ),
    )
}

/// A test case that records, in the workspace's `case-times`, when it ran, around `body`.
fn timed_case(name: &str, body: &str) -> String {
    format!(
        r#"
fn now() -> f64 {{
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}}
#[test]
fn {name}() {{
    let start = now();
    {body}
    let line = format!("{{start}} {{}} {{}}\n", now(), env!("CARGO_PKG_NAME"));
    let times = concat!(env!("CARGO_MANIFEST_DIR"), "/../case-times");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(times).unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
}}
"#
    )
}

/// The packages in a comma-separated list, when there is one.
fn listed(word: Option<&&str>) -> Vec<String> {
    word.map(|word| word.split(',').map(str::to_owned).collect())
        .unwrap_or_default()
}

/// The Cargo calls in `compiles` and the cases in `case-times`, each case on one thread.
fn spans(compiles: &str, cases: &str) -> Vec<Span> {
    let number = |word: &str| word.parse::<f64>().expect("a time");
    let mut spans: Vec<Span> = compiles
        .lines()
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            Span {
                from: number(words[0]),
                to: number(words[1]),
                threads: words[2].parse().expect("a job count"),
                kind: words[3].to_owned(),
                packages: listed(words.get(4)),
            }
        })
        .collect();
    spans.extend(cases.lines().map(|line| {
        let words: Vec<&str> = line.split(' ').collect();
        Span {
            from: number(words[0]),
            to: number(words[1]),
            threads: 1,
            kind: "case".into(),
            packages: listed(words.get(2)),
        }
    }));
    spans
}

/// Checks that no two Cargo calls of the run overlapped, and that every build had all its threads.
fn in_turns(spans: &[Span], shown: &str) {
    let mut calls: Vec<&Span> = spans.iter().filter(|span| span.kind != "case").collect();
    calls.sort_by(|a, b| a.from.total_cmp(&b.from));
    for pair in calls.windows(2) {
        let kinds = (&pair[0].kind, &pair[1].kind);
        assert!(pair[0].to <= pair[1].from, "{kinds:?} overlapped:\n{shown}");
    }
    let builds = jobs_of(spans, "build");
    assert!(
        builds.iter().all(|jobs| *jobs == SHARE),
        "{builds:?}:\n{shown}"
    );
}

/// The compiler jobs of each recorded call of `kind`, in the order the calls started.
fn jobs_of(spans: &[Span], kind: &str) -> Vec<u32> {
    let mut calls: Vec<&Span> = spans.iter().filter(|span| span.kind == kind).collect();
    calls.sort_by(|a, b| a.from.total_cmp(&b.from));
    calls.iter().map(|span| span.threads).collect()
}

/// The recorded spans of the run in `sample`, with `tools` holding the compile log.
fn recorded(sample: &crate::common::Sample, tools: &Path) -> (Vec<Span>, String) {
    let compiles = fs::read_to_string(tools.join("compiles")).expect("compile log");
    let cases = fs::read_to_string(sample.dir.path().join("case-times")).unwrap_or_default();
    (
        spans(&compiles, &cases),
        format!("{compiles}cases:\n{cases}"),
    )
}

/// Gives the crate the feature `x`. A target that turns it on and names its package as
/// [`alone`] does builds alone: no `package/feature` spelling keeps the feature to that package
/// in a group's call.
fn featured(sample: &crate::common::Sample, name: &str) {
    let manifest = sample.dir.path().join(name).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("manifest");
    fs::write(&manifest, format!("{text}[features]\nx = []\n")).expect("features");
}

/// The package `name` as a target names it to build alone with its features: with its version.
fn alone(name: &str) -> String {
    format!("{name}@0.1.0")
}

/// Gives the crate the feature `x` and a build script that holds its build for a second, so
/// builds that were not kept apart would overlap.
fn featured_and_slow(sample: &crate::common::Sample, name: &str) {
    featured(sample, name);
    fs::write(
        sample.dir.path().join(name).join("build.rs"),
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(1)); }\n",
    )
    .expect("build script");
}

/// Each target allows itself the whole 8-thread share. Each case ends only once three cases run at
/// once, so the run passes only when the targets run side by side. `alpha` and `beta` build as one
/// group, `gamma` and `delta` each alone with their features. The group member that does not build
/// waits for the other's early case, so only three of the four can be sure to meet.
#[test]
fn rust_targets_capped_at_the_whole_share_run_side_by_side_and_build_in_turn() {
    let sources: Vec<(&str, String)> = ["alpha", "beta", "gamma", "delta"]
        .into_iter()
        .map(|name| {
            let wait = format!("marks::mark_and_wait(\"{name}\", 3);");
            (name, timed_case("meet", &wait))
        })
        .collect();
    let crates: Vec<(&str, &str)> = sources
        .iter()
        .map(|(name, source)| (*name, source.as_str()))
        .collect();
    let mut config = "[share]\ncpu = '4'\n\
                      [target.alpha]\nrunner = 'rust'\npackages = ['alpha']\nthreads = 4\n\
                      [target.beta]\nrunner = 'rust'\npackages = ['beta']\nthreads = 4\n"
        .to_owned();
    for name in ["gamma", "delta"] {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{}']\nthreads = 4\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(&config, &crates);
    for name in ["alpha", "beta", "gamma", "delta"] {
        featured_and_slow(&sample, name);
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    // Three cases meet while the last target builds, so the run funds them beside its build.
    let env = [
        ("PATH", path.as_str()),
        crate::common::FIXED_QUEUE,
        ("FG_TEST_THREAD_MEMORY_MIB", "3584"),
    ];
    let names = ["alpha", "beta", "gamma", "delta"];
    let (doc, exit) = super::rust_group::run_with(&sample, &names, &env);
    let logs: Vec<String> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .map(|name| log(target(&doc, name)))
        .collect();
    assert_eq!(exit, 0, "{doc}\n{}", logs.join("\n"));
    for name in ["alpha", "beta", "gamma", "delta"] {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
    assert_eq!(target(&doc, "alpha")["rust_build"], "group", "{doc}");
    assert_eq!(target(&doc, "gamma")["rust_build"], "alone", "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let cases: Vec<&Span> = spans.iter().filter(|span| span.kind == "case").collect();
    let beside = |one: &Span| {
        let running = cases
            .iter()
            .filter(|other| other.from <= one.from && one.from < other.to);
        running.count()
    };
    let most = cases.iter().map(|one| beside(one)).max().unwrap_or(0);
    assert!(most >= 3, "three cases ran at once:\n{shown}");
    assert!(
        spans
            .iter()
            .filter(|span| ["build", "case"].contains(&span.kind.as_str()))
            .all(|span| !span.packages.is_empty()),
        "every build and case names its packages:\n{shown}"
    );
    let builds = jobs_of(&spans, "build");
    assert_eq!(builds.len(), 3, "one group build and two alone:\n{shown}");
    in_turns(&spans, &shown);
}

/// Three targets with no `threads` start on one thread each, beside each other. Each builds alone
/// into the shared output folder and runs its doctests, and every one of those Cargo calls runs
/// by itself: rustdoc compiles each doctest, so a doctest pass waits for the run's builds as a
/// build does.
#[test]
fn builds_and_doctest_passes_run_one_at_a_time() {
    let documented = "/// ```\n/// assert_eq!(1 + 1, 2);\n/// ```\npub fn documented() {}\n";
    let sources: Vec<(&str, String)> = ["alpha", "beta", "gamma"]
        .into_iter()
        .map(|name| (name, format!("{}{documented}", timed_case(name, ""))))
        .collect();
    let crates: Vec<(&str, &str)> = sources
        .iter()
        .map(|(name, source)| (*name, source.as_str()))
        .collect();
    let mut config = "[share]\ncpu = '4'\n".to_owned();
    for (name, _) in &crates {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{}']\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(&config, &crates);
    for (name, _) in &crates {
        featured_and_slow(&sample, name);
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    assert_eq!(jobs_of(&spans, "build").len(), 3, "{shown}");
    assert_eq!(
        jobs_of(&spans, "doc").len(),
        3,
        "a doctest pass each:\n{shown}"
    );
    in_turns(&spans, &shown);
}

/// Two parts of one target build in turn, as two targets do.
#[test]
fn two_parts_capped_at_the_whole_share_build_in_turn() {
    let mut config = "[share]\ncpu = '4'\n\
                      [target.suite]\nrunner = 'parts'\nparts = ['p1', 'p2']\n"
        .to_owned();
    for name in ["p1", "p2"] {
        config.push_str(&format!(
            "[target.{name}]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['{}']\n\
             threads = 4\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(
        &config,
        &[
            ("p1", "#[test] fn p1() {}\n"),
            ("p2", "#[test] fn p2() {}\n"),
        ],
    );
    featured(&sample, "p1");
    featured(&sample, "p2");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["suite"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    assert_eq!(jobs_of(&spans, "build").len(), 2, "{shown}");
    in_turns(&spans, &shown);
}

/// Two parts of one group, 2 threads each on a 4-thread share, whose group's kinds would give
/// `alpha` an integration test it does not run, so the group builds in one call per set of kinds.
/// The two calls take turns.
#[test]
fn a_group_split_by_its_kinds_builds_its_calls_in_turn() {
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.suite]\nrunner = 'parts'\nparts = ['alpha', 'beta']\n\
         [target.alpha]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['a']\nlib = true\n\
         threads = 2\n\
         [target.beta]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['b']\nlib = true\n\
         tests = true\nthreads = 2\n",
        &[("a", "#[test] fn a() {}\n"), ("b", "#[test] fn b() {}\n")],
    );
    let tests = sample.dir.path().join("a/tests");
    fs::create_dir_all(&tests).expect("a's tests");
    fs::write(
        tests.join("it.rs"),
        "#[test]\nfn it() { panic!(\"alpha names only its library\"); }\n",
    )
    .expect("an integration test alpha does not run");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["suite"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let mut builds: Vec<&Span> = spans.iter().filter(|span| span.kind == "build").collect();
    builds.sort_by(|a, b| a.packages.cmp(&b.packages));
    let mut packages: Vec<&[String]> = builds.iter().map(|span| span.packages.as_slice()).collect();
    // A call asks Cargo once more when the other one built a unit of theirs while it ran.
    packages.dedup();
    assert_eq!(
        packages,
        [["a".to_owned()], ["b".to_owned()]],
        "one call per set of kinds:\n{shown}"
    );
    in_turns(&spans, &shown);
}

/// `a`'s source changed while its time did not, so its target asks Cargo a second time. `c` builds
/// in between, and the second call of `a` waits for its turn like any other build.
#[test]
fn a_second_call_for_one_build_waits_for_its_turn() {
    let mut config = "[share]\ncpu = '4'\n".to_owned();
    for name in ["a", "c"] {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{}']\nthreads = 4\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(
        &config,
        &[("a", "#[test] fn a() {}\n"), ("c", "#[test] fn c() {}\n")],
    );
    featured(&sample, "a");
    featured_and_slow(&sample, "c");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["a"], &path);
    assert_eq!(exit, 0, "{doc}");
    let source = sample.dir.path().join("a/src/lib.rs");
    let built = fs::metadata(&source).and_then(|data| data.modified());
    fs::write(&source, "#[test] fn b() {}\n").expect("an edit");
    let file = fs::File::options().write(true).open(&source);
    let file = file.expect("the source");
    file.set_modified(built.expect("a time")).expect("its time");
    fs::write(tools.path().join("compiles"), "").expect("a new log");

    let (doc, exit) = run(&sample, &["a", "c"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let of_a = |span: &&Span| span.kind == "build" && span.packages == ["a"];
    assert!(spans.iter().filter(of_a).count() > 1, "{shown}");
    in_turns(&spans, &shown);
}

/// On a 2-thread share, `a` and `b` start and `c` waits. `b` ends at once, and `a`'s case ends only
/// once `c` ran. `c`, a command that lends no slot, can start only on the thread `b` gave back, so the run passes only
/// when a retired target's threads go back while another target still tests, not when the slowest
/// one ends.
#[test]
fn a_target_that_is_done_gives_its_threads_back_while_another_still_tests() {
    let config = "[share]\ncpu = '2'\n\
                  [target.a]\nrunner = 'rust'\npackages = ['a']\n\
                  [target.b]\nrunner = 'command'\ncommand = ['true']\n\
                  [target.c]\nrunner = 'command'\n\
                  command = ['sh', '-c', 'mkdir -p case-marks && touch case-marks/c']\n";
    let case = "#[test] fn a() { marks::mark_and_wait(\"a\", 2); }\n";
    let sample = workspace(config, &[("a", case)]);
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["a", "b", "c"], &path);
    let logs: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|name| log(target(&doc, name)))
        .collect();
    assert_eq!(exit, 0, "{doc}\n{}", logs.join("\n"));
    for name in ["a", "b", "c"] {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
}
