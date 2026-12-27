//! A run's Rust checks start side by side, each capped by its `threads`, and the Cargo calls among
//! them take turns: a build on every thread of the run, a doctest pass on its check's own. A check
//! that is done gives its threads back while another still tests.

use super::rust_group::wide as run;
use super::rust_pool::{boundary, log, workspace, workspace_of};
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, fixture, target};
use std::fs;
use std::path::Path;

/// The threads of the run's share, which the fixtures here ask for unless they say otherwise.
const MACHINE: u32 = 4;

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
        builds.iter().all(|jobs| *jobs == MACHINE),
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
fn recorded(sample: &Sample, tools: &Path) -> (Vec<Span>, String) {
    let compiles = fs::read_to_string(tools.join("compiles")).expect("compile log");
    let cases = fs::read_to_string(sample.dir.path().join("case-times")).unwrap_or_default();
    (
        spans(&compiles, &cases),
        format!("{compiles}cases:\n{cases}"),
    )
}

/// Gives the crate the feature `x`. A check that turns it on and names its package as
/// [`alone`] does builds alone: no `package/feature` spelling keeps the feature to that package
/// in a group's call.
fn featured(sample: &Sample, name: &str) {
    let manifest = sample.dir.path().join(name).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("manifest");
    fs::write(&manifest, format!("{text}[features]\nx = []\n")).expect("features");
}

/// The tests of the package `name` as they build alone with its features: it has its version. `more`
/// follows as further keys.
fn alone(name: &str, more: &str) -> String {
    format!("{name}: {{ packages: ['{name}@0.1.0'], features: [x]{more} }}\n")
}

/// Gives the crate the feature `x` and a build script that holds its build for `millis`, so builds
/// that were not kept apart would overlap.
fn featured_and_slow(sample: &Sample, name: &str, millis: u32) {
    featured(sample, name);
    fs::write(
        sample.dir.path().join(name).join("build.rs"),
        format!(
            "fn main() {{ std::thread::sleep(std::time::Duration::from_millis({millis})); }}\n"
        ),
    )
    .expect("build script");
}

/// Each check allows itself the whole share. Each case ends only once three cases run at
/// once, so the run passes only when the checks run side by side. `alpha` and `beta` build as one
/// group, `gamma` and `delta` each alone with their features.
#[test]
fn rust_checks_capped_at_the_whole_share_run_side_by_side_and_build_in_turn() {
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
    let groups = format!(
        "alpha: {{ packages: [alpha], parallel: true }}\n\
         beta: {{ packages: [beta], parallel: true }}\n{}{}",
        alone("gamma", ", parallel: true"),
        alone("delta", ", parallel: true"),
    );
    let sample = workspace(&groups, &crates);
    sample.machine("cpu=4");
    for name in ["alpha", "beta", "gamma", "delta"] {
        featured_and_slow(&sample, name, 500);
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    // Three cases meet while the last check builds, so the run funds them beside its build.
    let env = [
        ("PATH", path.as_str()),
        crate::common::FIXED_QUEUE,
        ("FG_TEST_THREAD_MEMORY_MIB", "3584"),
    ];
    let names = ["rust.alpha", "rust.beta", "rust.gamma", "rust.delta"];
    let (doc, exit) = super::rust_group::run_with(&sample, &names, &env);
    let logs: Vec<String> = names.iter().map(|name| log(target(&doc, name))).collect();
    assert_eq!(exit, 0, "{doc}\n{}", logs.join("\n"));
    for name in names {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "group", "{doc}");
    assert_eq!(target(&doc, "rust.gamma")["rust_build"], "alone", "{doc}");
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

/// Three checks with no `threads` start on one thread each, beside each other. Each builds alone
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
    let groups: String = crates.iter().map(|(name, _)| alone(name, "")).collect();
    let sample = workspace(&groups, &crates);
    sample.machine("cpu=4");
    for (name, _) in &crates {
        featured_and_slow(&sample, name, 500);
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["rust.alpha", "rust.beta", "rust.gamma"], &path);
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

/// The two parts of one check, one for each Cargo project, build in turn, as two checks do.
#[test]
fn two_parts_capped_at_the_whole_share_build_in_turn() {
    let sample = Sample::with_config(&[(
        "boundaries/rust.yaml",
        &boundary("suite: { parallel: true }"),
    )]);
    sample.machine("cpu=4");
    let root = sample.dir.path();
    for name in ["p1", "p2"] {
        write_crate(root, name, "", &format!("#[test] fn {name}() {{}}\n"));
        generate_lockfile(&root.join(name));
    }
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["rust.suite"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    assert_eq!(jobs_of(&spans, "build").len(), 2, "{shown}");
    in_turns(&spans, &shown);
}

/// Two checks that build together, and whose programs would give `alpha` an integration test it does
/// not run, so they build in one call per set of programs. The two calls take turns.
#[test]
fn a_build_split_by_its_programs_makes_its_calls_in_turn() {
    let sample = workspace(
        "alpha: { packages: [a], programs: [lib], parallel: true }\n\
         beta: { packages: [b], programs: [lib, tests], parallel: true }",
        &[("a", "#[test] fn a() {}\n"), ("b", "#[test] fn b() {}\n")],
    );
    sample.machine("cpu=4");
    let tests = sample.dir.path().join("a/tests");
    fs::create_dir_all(&tests).expect("a's tests");
    fs::write(
        tests.join("it.rs"),
        "#[test]\nfn it() { panic!(\"alpha names only its library\"); }\n",
    )
    .expect("an integration test alpha does not run");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["rust.alpha", "rust.beta"], &path);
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
        "one call per set of programs:\n{shown}"
    );
    in_turns(&spans, &shown);
}

/// `a`'s source changed while its time did not, so its check asks Cargo a second time. `c` builds
/// in between, and the second call of `a` waits for its turn like any other build.
#[test]
fn a_second_call_for_one_build_waits_for_its_turn() {
    let groups = ["a", "c"].map(|name| alone(name, ", parallel: true"));
    let sample = workspace(
        &groups.concat(),
        &[("a", "#[test] fn a() {}\n"), ("c", "#[test] fn c() {}\n")],
    );
    sample.machine("cpu=4");
    featured(&sample, "a");
    featured_and_slow(&sample, "c", 1000);
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let (doc, exit) = run(&sample, &["rust.a"], &path);
    assert_eq!(exit, 0, "{doc}");
    let source = sample.dir.path().join("a/src/lib.rs");
    let built = fs::metadata(&source).and_then(|data| data.modified());
    fs::write(&source, "#[test] fn b() {}\n").expect("an edit");
    let file = fs::File::options().write(true).open(&source);
    let file = file.expect("the source");
    file.set_modified(built.expect("a time")).expect("its time");
    fs::write(tools.path().join("compiles"), "").expect("a new log");

    let (doc, exit) = run(&sample, &["rust.a", "rust.c"], &path);
    assert_eq!(exit, 0, "{doc}");
    let (spans, shown) = recorded(&sample, tools.path());
    let of_a = |span: &&Span| span.kind == "build" && span.packages == ["a"];
    assert!(spans.iter().filter(of_a).count() > 1, "{shown}");
    in_turns(&spans, &shown);
}

/// On a 2-thread share, `a`'s case ends only once `c` ran, and `c` can start only on the slot that `b`
/// gave back. So the run passes only when a check that is done gives its slot back while another
/// still tests, not when the slowest one ends.
#[test]
fn a_check_that_is_done_gives_its_threads_back_while_another_still_tests() {
    let mut rust = boundary("a: { packages: [a] }");
    rust.push_str(
        "custom:\n  b: { type: test, run: ['true'] }\n  \
         c: { type: test, run: [sh, -c, 'mkdir -p case-marks && touch case-marks/c'] }\n",
    );
    let case = "#[test] fn a() { marks::mark_and_wait(\"a\", 2); }\n";
    let sample = workspace_of(&[("boundaries/rust.yaml", &rust)], &[("a", case)]);
    sample.machine("cpu=2");
    let tools = tempfile::tempdir().expect("tools");
    let path = compiles(tools.path());
    let names = ["rust.a", "rust.b", "rust.c"];
    let (doc, exit) = run(&sample, &names, &path);
    let logs: Vec<String> = names.iter().map(|name| log(target(&doc, name))).collect();
    assert_eq!(exit, 0, "{doc}\n{}", logs.join("\n"));
    for name in names {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
}

/// The second build becomes ready only once a real doctest is running. Both that
/// doctest and the first native case would wait for the second package's case.
#[test]
fn a_doctest_on_one_slot_yields_to_a_build_that_arrives_later() {
    let groups = "first: { packages: [first], parallel: true }\n\
                  later: { packages: [later], programs: [lib], recipes: [ready] }";
    let config = [
        ("boundaries/rust.yaml", &*boundary(groups)),
        (
            "recipes/ready.yaml",
            &*super::rust_pool::recipe_until(&["case-marks/doc"]),
        ),
    ];
    let first = r#"
#[test] fn meet() { marks::mark_and_wait("first", 3); }
/// ```
/// std::fs::write("../doc-pid", std::process::id().to_string()).unwrap();
/// marks::mark_and_wait("doc", 3);
/// ```
pub fn example() {}
"#;
    let later = r#"#[test] fn meet() { marks::mark_and_wait("later", 3); }"#;
    let sample = workspace_of(&config, &[("first", first), ("later", later)]);
    sample.machine("cpu=4");
    let tools = tempfile::tempdir().unwrap();
    let watch = r#"
case " $* " in
  *" --no-run "*)
    if test -f doc-pid && test -e "/proc/$(cat doc-pid)"; then touch overlap; fi ;;
esac
"#;
    let path = fixture::cargo_shim(tools.path(), watch);
    let (doc, exit) = run(&sample, &["rust.first", "rust.later"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert!(!sample.dir.path().join("overlap").exists(), "{doc}");
    assert!(!log(target(&doc, "rust.first")).contains("the doctests ran beside"));
}

/// Cargo compiles the helper's absolute path into each integration test. Both
/// cases start it only after the second build has installed its own helper.
#[test]
fn two_builds_of_a_binary_keep_their_own_helper_until_the_last_case() {
    let groups = "\
first: { packages: [app], programs: [tests], case-limit: 30s }
second: { packages: [app], programs: [tests], features: [x], case-limit: 30s }";
    let sample = workspace(groups.lines().last().unwrap(), &[("app", "")]);
    sample.machine("cpu=4");
    featured(&sample, "app");
    sample.write(
        "app/src/main.rs",
        r#"fn main() { println!("{}", cfg!(feature = "x")); }"#,
    );
    sample.write(
        "app/tests/client.rs",
        r#"
#[test]
fn client() {
    use std::path::Path;
    let mode = if cfg!(feature = "x") { "second" } else { "first" };
    let bin = env!("CARGO_BIN_EXE_app");
    if Path::new("../.git/warm").exists() {
        assert!(Path::new(bin).is_file());
        return;
    }
    marks::mark_and_wait(mode, 2);
    assert_eq!(std::env::var("CARGO_BIN_EXE_app").unwrap(), bin);
    let output = std::process::Command::new(bin).output().unwrap();
    std::fs::write(format!("../.git/{mode}.out"), &output.stdout).unwrap();
    assert_eq!(output.stdout, b"true\n");
}
"#,
    );
    crate::common::commit(sample.dir.path(), "one build of a helper");
    let env = [crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY];
    sample.write(".git/warm", "");
    let (doc, exit) = super::rust_group::run_with(&sample, &["rust.second", "--no-cache"], &env);
    assert_eq!(exit, 0, "{doc}");
    fs::remove_file(sample.dir.path().join(".git/warm")).unwrap();
    sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
    crate::common::commit(sample.dir.path(), "two builds of the helper");
    let (doc, exit) = super::rust_group::run_with(&sample, &["rust.first", "rust.second"], &env);
    assert_eq!(exit, 1, "{doc}");
    let answer = |group| fs::read(sample.dir.path().join(format!(".git/{group}.out"))).unwrap();
    assert_eq!(answer("first"), b"false\n");
    assert_eq!(answer("second"), b"true\n");
    assert_eq!(target(&doc, "rust.first")["cases"]["failed"], 1, "{doc}");
    assert_eq!(target(&doc, "rust.second")["cases"]["passed"], 1, "{doc}");
}
