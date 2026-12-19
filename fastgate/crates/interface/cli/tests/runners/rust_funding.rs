//! A run's Rust targets start side by side, each capped by its `threads`, and every Cargo build
//! among those that write one output folder runs alone, on the threads no other target of the
//! folder uses, so compiler jobs and test cases together never pass the run's width. A capped
//! target that nobody funds starts on no less than half its cap, and a target that is done gives its threads
//! back while another still tests.

use super::rust_group::run;
use super::rust_pool::{log, workspace};
use crate::common::{fixture, target};
use std::fs;
use std::path::Path;

/// The threads of the run's share, which the fixtures here ask for unless they say otherwise.
const SHARE: u32 = 8;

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

/// The most threads the spans used at once: compiler jobs and running cases together. A case that
/// started while the Cargo call that builds its own package already ran is left out of that
/// call's moments: the run starts a test binary's cases as soon as Cargo links it, so they overlap
/// the end of the build that linked them by design. Every other case counts, above all the cases
/// of a target that runs them while another target builds.
fn peak(spans: &[Span]) -> u32 {
    spans
        .iter()
        .map(|at| {
            let running = |span: &&Span| span.from <= at.from && at.from < span.to;
            let call = spans
                .iter()
                .filter(running)
                .find(|span| span.kind != "case");
            let streamed = |case: &Span| {
                call.is_some_and(|call| {
                    call.from <= case.from
                        && !case.packages.is_empty()
                        && case
                            .packages
                            .iter()
                            .all(|package| call.packages.contains(package))
                })
            };
            spans
                .iter()
                .filter(running)
                .filter(|span| span.kind != "case" || !streamed(span))
                .map(|span| span.threads)
                .sum()
        })
        .max()
        .unwrap_or(0)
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
/// group, `gamma` and `delta` each alone with their features, all into one output folder. The
/// first build takes every thread, because every other target waits for it, and each later build
/// only the threads that no running case uses, so compiler jobs and cases together stay within
/// the share. The group member that does not build waits for the other's early case, so only
/// three of the four can be sure to meet.
#[test]
fn rust_targets_capped_at_the_whole_share_run_side_by_side_within_its_threads() {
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
    let mut config = "[share]\ncpu = '8'\n\
                      [target.alpha]\nrunner = 'rust'\npackages = ['alpha']\nthreads = 8\n\
                      [target.beta]\nrunner = 'rust'\npackages = ['beta']\nthreads = 8\n"
        .to_owned();
    for name in ["gamma", "delta"] {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{}']\nthreads = 8\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(&config, &crates);
    for name in ["alpha", "beta", "gamma", "delta"] {
        featured_and_slow(&sample, name);
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma", "delta"], &path);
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
    let width = doc["width"].as_u64().expect("the run's width");
    assert!(width >= 3, "three cases ran at once: {doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    assert!(
        spans
            .iter()
            .filter(|span| ["build", "case"].contains(&span.kind.as_str()))
            .all(|span| !span.packages.is_empty()),
        "every build and case names its packages:\n{shown}"
    );
    let builds = jobs_of(&spans, "build");
    assert_eq!(builds.len(), 3, "one group build and two alone:\n{shown}");
    assert_eq!(
        builds[0], SHARE,
        "the first build on every thread, as each other target waits:\n{shown}"
    );
    let peak = peak(&spans);
    assert!(
        peak <= SHARE,
        "{peak} compiler jobs and cases at once on a {SHARE}-thread share:\n{shown}"
    );
}

/// Three targets with no `threads` start on one thread each, beside each other. Each builds alone
/// into the shared output folder and runs its doctests, and every one of those Cargo calls runs
/// by itself: rustdoc compiles each doctest, so a doctest pass waits for the folder's builds as a
/// build does. The first build gets every thread, and no call takes threads a case uses.
#[test]
fn builds_and_doctest_passes_of_one_output_folder_run_one_at_a_time_within_the_share() {
    let documented = "/// ```\n/// assert_eq!(1 + 1, 2);\n/// ```\npub fn documented() {}\n";
    let sources: Vec<(&str, String)> = ["alpha", "beta", "gamma"]
        .into_iter()
        .map(|name| (name, format!("{}{documented}", timed_case(name, ""))))
        .collect();
    let crates: Vec<(&str, &str)> = sources
        .iter()
        .map(|(name, source)| (*name, source.as_str()))
        .collect();
    let mut config = "[share]\ncpu = '8'\n".to_owned();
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
    let mut calls: Vec<&Span> = spans.iter().filter(|span| span.kind != "case").collect();
    calls.sort_by(|a, b| a.from.total_cmp(&b.from));
    assert_eq!(
        calls[0].threads, SHARE,
        "the first build on every thread:\n{shown}"
    );
    for pair in calls.windows(2) {
        assert!(
            pair[0].to <= pair[1].from,
            "a {} and a {} of one output folder overlapped:\n{shown}",
            pair[0].kind,
            pair[1].kind
        );
    }
    let peak = peak(&spans);
    assert!(
        peak <= SHARE,
        "{peak} compiler jobs and cases at once on a {SHARE}-thread share:\n{shown}"
    );
}

/// Two targets that differ in one variable which cannot choose Cargo's output folder never share a
/// build, because a build script may read it. They still write one folder, so the target that waits
/// lends its threads to the build that runs first.
#[test]
fn targets_that_differ_in_an_unrelated_variable_fund_each_others_builds() {
    let sample = workspace(
        "[share]\ncpu = '8'\n\
         [target.alpha]\nrunner = 'rust'\npackages = ['alpha']\n\
         [target.beta]\nrunner = 'rust'\npackages = ['beta']\nenv = { TEST_BIND = '0' }\n",
        &[
            ("alpha", &timed_case("alpha", "")),
            ("beta", &timed_case("beta", "")),
        ],
    );
    featured_and_slow(&sample, "alpha");
    featured_and_slow(&sample, "beta");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let builds = jobs_of(&spans, "build");
    assert_eq!(builds.len(), 2, "a build each:\n{shown}");
    assert_eq!(builds[0], SHARE, "on both targets' threads:\n{shown}");
    let peak = peak(&spans);
    assert!(
        peak <= SHARE,
        "{peak} compiler jobs and cases at once on a {SHARE}-thread share:\n{shown}"
    );
}

/// A capped Rust target that no other target funds builds on its own width, so among command
/// targets it waits for half its cap rather than start on the one thread they leave, and takes
/// all of it once they end.
#[test]
fn a_capped_target_nobody_funds_builds_on_at_least_half_its_cap() {
    let mut config = "[share]\ncpu = '8'\n\
                      [target.zz]\nrunner = 'rust'\npackages = ['zz']\nthreads = 8\nfeatures = ['x']\n"
        .to_owned();
    let commands = ["a1", "a2", "a3", "a4", "a5", "a6", "a7"];
    for name in commands {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'command'\ncommand = ['true']\n"
        ));
    }
    let sample = workspace(&config, &[("zz", "#[test] fn zz() {}\n")]);
    featured(&sample, "zz");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let mut selected = vec!["zz"];
    selected.extend(commands);
    let (doc, exit) = run(&sample, &selected, &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let builds = jobs_of(&spans, "build");
    assert!(
        builds.len() == 1 && (SHARE.div_ceil(2)..=SHARE).contains(&builds[0]),
        "zz built on at least half its cap, not on the one thread the commands left:\n{shown}"
    );
}

/// Two parts of one target that write one output folder fund each other's builds, as two targets
/// do: they start side by side though each may use the whole share, and the first build takes
/// every thread, because the other part waits for it.
#[test]
fn two_parts_capped_at_the_whole_share_fund_each_others_builds_within_it() {
    let mut config = "[share]\ncpu = '8'\n\
                      [target.suite]\nrunner = 'parts'\nparts = ['p1', 'p2']\n"
        .to_owned();
    for name in ["p1", "p2"] {
        config.push_str(&format!(
            "[target.{name}]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['{}']\n\
             threads = 8\nfeatures = ['x']\n",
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
    let builds = jobs_of(&spans, "build");
    assert_eq!((builds.len(), builds[0]), (2, SHARE), "{shown}");
    let peak = peak(&spans);
    assert!(peak <= SHARE, "{peak} threads at once:\n{shown}");
}

/// Two parts of one group, 4 threads each on an 8-thread share, whose group's kinds would give
/// `alpha` an integration test it does not run, so the group builds in one call per set of kinds.
/// Their output folder funds both calls and runs them one at a time, so the two together never
/// take more than the share.
#[test]
fn a_group_split_by_its_kinds_builds_its_calls_within_the_share() {
    let sample = workspace(
        "[share]\ncpu = '8'\n\
         [target.suite]\nrunner = 'parts'\nparts = ['alpha', 'beta']\n\
         [target.alpha]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['a']\nlib = true\n\
         threads = 4\n\
         [target.beta]\nselection = 'opt-in'\nrunner = 'rust'\npackages = ['b']\nlib = true\n\
         tests = true\nthreads = 4\n",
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
    let peak = peak(&spans);
    assert!(peak <= SHARE, "{peak} threads at once:\n{shown}");
}

/// On a 2-thread share, `a` and `b` start and `c` waits. `b` ends at once, and `a`'s case ends only
/// once `c`'s case runs. `c` can start only on the thread `b` gave back, so the run passes only
/// when a retired target's threads go back while another target of its output folder still
/// tests, not when the slowest one ends.
#[test]
fn a_target_that_is_done_gives_its_threads_back_while_another_still_tests() {
    let mut config = "[share]\ncpu = '2'\n".to_owned();
    for name in ["a", "b", "c"] {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{}']\nfeatures = ['x']\n",
            alone(name)
        ));
    }
    let sample = workspace(
        &config,
        &[
            ("a", "#[test] fn a() { marks::mark_and_wait(\"a\", 2); }\n"),
            ("b", "#[test] fn b() {}\n"),
            ("c", "#[test] fn c() { marks::mark_and_wait(\"c\", 2); }\n"),
        ],
    );
    for name in ["a", "b", "c"] {
        featured(&sample, name);
    }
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

/// `alpha` and `beta` run the same step and build as one group, as wide as both their threads, and
/// `gamma` tests all the while. The member that waits for the group's build lends `gamma` none of
/// its threads, because the build uses them. `gamma` runs another step, so the run starts all three
/// side by side, and the group's build is funded by its members alone.
#[test]
fn a_target_whose_threads_fund_its_groups_build_after_a_step_lends_none_of_them() {
    funds_its_groups_build_and_lends_none(
        "[step.one]\ncommand = ['true']\n[step.two]\ncommand = ['true']\n",
        ["needs = ['one']", "needs = ['two']"],
    );
}

/// The same with no steps: `alpha` and `beta` write one output folder, so their group's build is
/// funded through that folder's ledger, which counts the member that waits for it. That member
/// still lends `gamma` none of its threads.
#[test]
fn a_member_its_folders_build_counts_lends_none_of_its_threads() {
    funds_its_groups_build_and_lends_none("", ["", ""]);
}

fn funds_its_groups_build_and_lends_none(steps: &str, [group_needs, gamma_needs]: [&str; 2]) {
    let body = "std::thread::sleep(std::time::Duration::from_millis(200));";
    let cases: String = (0..12)
        .map(|n| format!("mod m{n} {{ {} }}\n", timed_case("gamma", body)))
        .collect();
    let rust = |name: &str, more: &str| {
        format!("[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\n{more}\n")
    };
    let config = format!(
        "[share]\ncpu = '8'\n{steps}{}{}{}",
        rust("alpha", group_needs),
        rust("beta", group_needs),
        rust(
            "gamma",
            &format!("{gamma_needs}\ntarget-dir = 'target-gamma'")
        )
    );
    let sample = workspace(
        &config,
        &[
            ("alpha", "#[test] fn alpha() {}\n"),
            ("beta", "#[test] fn beta() {}\n"),
            ("gamma", cases.as_str()),
        ],
    );
    // The group's build ends once three of `gamma`'s cases have.
    fs::write(
        sample.dir.path().join("alpha/build.rs"),
        r#"fn main() {
    let times = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-times");
    let ended = || std::fs::read_to_string(&times).map_or(0, |times| times.lines().count());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while ended() < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#,
    )
    .expect("build script");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    assert!(
        jobs_of(&spans, "build").contains(&(SHARE - 1)),
        "the group builds on both its members' threads:\n{shown}"
    );
    let peak = peak(&spans);
    assert!(
        peak <= SHARE,
        "{peak} compiler jobs and cases at once on a {SHARE}-thread share:\n{shown}"
    );
}
