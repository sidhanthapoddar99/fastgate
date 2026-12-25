//! The keys, arguments and values a suite runner refuses.

use super::{suite, target};

#[test]
fn a_project_driver_keeps_launcher_words_before_args() {
    let root = tempfile::tempdir().unwrap();
    for runner in ["bun", "vitest"] {
        let text = format!("runner = '{runner}'\nlauncher = ['bun','run','check','{{args}}']");
        let driver = suite(root.path(), &text);
        assert_eq!(driver.driver().unwrap(), ["bun", "run", "check"]);
    }
}

/// The one fault of a target with these keys, as its code, its key and its cause.
fn fault(body: &str) -> (&'static str, String, String) {
    let root = tempfile::tempdir().expect("temp");
    let faults = target(root.path(), body).expect_err(body);
    assert_eq!(faults.len(), 1, "{body}: {faults:#?}");
    let key = faults[0].location.as_ref().and_then(|at| at.key.clone());
    (
        faults[0].code.id,
        key.unwrap_or_default(),
        faults[0].cause.clone(),
    )
}

/// Every key a runner of its own reads, with a value of the right type.
const KEYS: &[(&str, &str)] = &[
    ("command", "['true']"),
    ("junit", "true"),
    ("manifest", "'Cargo.toml'"),
    ("packages", "['a']"),
    ("features", "['a']"),
    ("filter", "'a'"),
    ("worker-urls-env", "'TEST_WORKERS'"),
    ("case-prefixes", "['api::']"),
    ("target-dir", "'a'"),
    ("cwd", "'.'"),
    ("root", "'.'"),
    ("paths", "['a']"),
    ("launcher", "['a']"),
    ("executable", "'a'"),
    ("version", "'1.0.0'"),
    ("project-file", "'a'"),
    ("args", "['--a']"),
    ("parts", "['a']"),
    ("trimpath", "true"),
    ("lib", "true"),
    ("doc", "true"),
    ("case-wrap", "['a']"),
    ("profile", "'a'"),
    ("split", "true"),
    ("isolate", "true"),
    ("runtime", "'bun'"),
    ("test-files", "{ patterns=['*.test.ts'] }"),
    ("source", "'.'"),
    ("preset", "'a'"),
    ("configure", "['a']"),
    ("share-compiles", "true"),
    ("mode", "'edit'"),
];

#[test]
fn a_key_another_runner_reads_is_refused_by_name() {
    let web = ["cwd", "paths", "launcher", "executable", "args"];
    let reads: [(&str, &[&str]); 9] = [
        (
            "pytest",
            &[
                "cwd",
                "paths",
                "executable",
                "args",
                "split",
                "worker-urls-env",
            ],
        ),
        ("vitest", &[&web[..], &["runtime"]].concat()),
        ("jest", &web),
        ("bun", &[&web[..], &["isolate", "test-files"]].concat()),
        (
            "cmake",
            &[
                "args",
                "profile",
                "source",
                "preset",
                "configure",
                "share-compiles",
            ],
        ),
        ("dotnet", &["cwd", "project-file", "args", "profile"]),
        ("unity", &["cwd", "executable", "mode"]),
        ("go", &["cwd", "packages", "trimpath"]),
        (
            "rust",
            &[
                "manifest",
                "packages",
                "features",
                "filter",
                "case-prefixes",
                "target-dir",
                "cwd",
                "lib",
                "doc",
                "case-wrap",
                "profile",
                "args",
            ],
        ),
    ];
    let root = tempfile::tempdir().expect("temp");
    for (runner, reads) in reads {
        for (key, value) in KEYS {
            let mut body = format!("runner = '{runner}'\n{key} = {value}");
            if runner == "pytest" && *key == "worker-urls-env" {
                body.push_str("\nsplit=false\ndatabase='d'\ncache-inputs='never'");
            }
            if runner == "rust" && *key == "case-prefixes" {
                body.push_str("\nlib = true");
            }
            if reads.contains(key) {
                if let Err(faults) = target(root.path(), &body) {
                    panic!("{body}: {faults:#?}");
                }
                continue;
            }
            let (code, at, cause) = fault(&body);
            assert_eq!((code, at), ("FG6002", format!("target.t.{key}")), "{body}");
            let want = format!("`{key}` is not read by `runner = \"{runner}\"`");
            assert!(cause.contains(&want), "{cause}");
        }
    }
}

#[test]
fn an_argument_fastgate_gives_the_tool_itself_is_refused() {
    for (runner, arg, flag, says) in [
        ("vitest", "--reporter=json", "--reporter", "results"),
        (
            "vitest",
            "--outputFile.junit=a.xml",
            "--outputFile",
            "results",
        ),
        (
            "vitest",
            "--max-workers=2",
            "--maxWorkers",
            "number of threads",
        ),
        ("vitest", "-w", "--watch", "ends"),
        ("vitest", "-u", "--update", "snapshots"),
        ("vitest", "--shard=1/2", "--shard", "whole suite"),
        (
            "vitest",
            "--changed",
            "--changed",
            "`fastgate run --changed`",
        ),
        ("vitest", "--last-failed", "--lastFailed", "whole suite"),
        ("vitest", "--mergeReports=a", "--mergeReports", "results"),
        ("jest", "--runInBand", "--runInBand", "number of threads"),
        ("jest", "-i", "--runInBand", "number of threads"),
        ("jest", "--lastCommit", "--lastCommit", "whole suite"),
        ("jest", "-f", "--onlyFailures", "whole suite"),
        (
            "jest",
            "--findRelatedTests",
            "--findRelatedTests",
            "whole suite",
        ),
        ("bun", "--only-failures", "--only-failures", "results"),
        ("jest", "-w=2", "--maxWorkers", "number of threads"),
        ("jest", "--watchAll", "--watchAll", "ends"),
        ("jest", "--update-snapshot", "--updateSnapshot", "snapshots"),
        ("jest", "-o", "--onlyChanged", "`fastgate run --changed`"),
        ("bun", "--parallel", "--parallel", "number of threads"),
        (
            "bun",
            "--reporter-outfile=a",
            "--reporter-outfile",
            "results",
        ),
        (
            "bun",
            "--update-snapshots",
            "--update-snapshots",
            "snapshots",
        ),
        (
            "pytest",
            "--collect-only",
            "--collect-only",
            "proves nothing",
        ),
        ("pytest", "--co", "--co", "proves nothing"),
        ("pytest", "--basetemp=tmp", "--basetemp", "short path"),
        ("cmake", "--repeat", "--repeat", "second try"),
        ("cmake", "--rerun-failed", "--rerun-failed", "whole suite"),
        ("cmake", "--test-dir=b", "--test-dir", "lists the tests"),
        ("cmake", "-N", "--show-only", "lists the tests"),
        ("cmake", "-I", "--tests-information", "number"),
        ("dotnet", "--logger:trx", "--logger", "results"),
        ("dotnet", "--report-trx", "--report-trx", "results"),
        ("dotnet", "-m:8", "-m", "number of threads"),
        (
            "dotnet",
            "-maxcpucount:8",
            "-maxcpucount",
            "number of threads",
        ),
        ("dotnet", "-c", "-c", "`profile`"),
        ("dotnet", "--project=A", "--project", "`project-file`"),
        ("dotnet", "--filter", "--filter", "whole suite"),
        ("dotnet", "--no-build", "--no-build", "older build"),
        ("dotnet", "-nodeReuse:true", "-nodeReuse", "build server"),
        (
            "dotnet",
            "--retry-failed-tests",
            "--retry-failed-tests",
            "a failure",
        ),
    ] {
        let (code, at, cause) = fault(&format!("runner = '{runner}'\nargs = ['a', '{arg}']"));
        assert_eq!((code, &*at), ("FG2013", "target.t.args[1]"), "{arg}");
        let named = cause.split('`').nth(3).unwrap_or_default();
        let short = !arg.starts_with("--");
        assert_eq!(
            named,
            if short {
                arg.split(['=', ':']).next().unwrap()
            } else {
                flag
            }
        );
        assert!(cause.contains(says), "{cause}");
    }
    let root = tempfile::tempdir().expect("temp");
    for body in [
        "runner = 'vitest'\nargs = ['--config', 'vitest.unit.ts', '--no-watch', 'update']",
        "runner = 'jest'\nargs = ['--watchman=false']",
        "runner = 'cmake'\nargs = ['--rerun-failure', '-j', '2']",
        "runner = 'pytest'\nargs = ['-m', 'not slow', '-n', '4']",
        "runner = 'dotnet'\nargs = ['-p:X=1', '--coverage', '--framework', 'net8.0', '--', 'a:b']",
    ] {
        suite(root.path(), body);
    }
}

#[test]
fn a_value_that_cannot_be_one_word_of_the_command_is_refused() {
    for (body, at) in [
        ("runner = 'pytest'\npaths = ['-x']", "target.t.paths[0]"),
        ("runner = 'bun'\nlauncher = ['']", "target.t.launcher[0]"),
        ("runner = 'cmake'\npreset = ''", "target.t.preset"),
        ("runner = 'cmake'\nprofile = '-G'", "target.t.profile"),
        ("runner = 'cmake'\nsource = '/'", "target.t.source"),
        (
            "runner = 'cmake'\nconfigure = ['-GNinja', '-Bbuild']",
            "target.t.configure[1]",
        ),
        (
            "runner = 'cmake'\nconfigure = ['-S', 'x']",
            "target.t.configure[0]",
        ),
        ("runner = 'dotnet'\nprofile = ' '", "target.t.profile"),
    ] {
        let (code, key, _) = fault(body);
        assert_eq!((code, &*key), ("FG2013", at), "{body}");
    }
}

#[test]
fn a_project_launcher_replaces_the_program_only_with_a_final_argument_list() {
    for launch in [
        "['{args}']",
        "['bun','{args}', 'word']",
        "['bun','{args}','{args}']",
    ] {
        let body = format!("runner = 'bun'\ncache-inputs = 'never'\nlauncher = {launch}");
        assert_eq!(fault(&body).0, "FG2013");
    }
    for extra in [
        "cache-inputs='declared'",
        "cache-inputs='never'\nexecutable='other'",
    ] {
        let body = format!("runner = 'bun'\nlauncher = ['bun','run','check','{{args}}']\n{extra}");
        assert_eq!(fault(&body).0, "FG2013");
    }
}

#[test]
fn a_runner_owns_the_file_list_and_runtime_it_keys() {
    for body in [
        "runner='bun'\nbunfig='../outside'",
        "runner='bun'\nbunfig='config.toml'\nargs=['--config=other.toml']",
        "runner='bun'\ntest-files={patterns=['!only']}",
        "runner='bun'\ntest-files={root='../out',patterns=['*.ts']}",
        "runner='bun'\ntest-files={patterns=['../*.ts']}",
        "runner='bun'\npaths=['src']\ntest-files={patterns=['*.ts']}",
        "runner='bun'\nlauncher=['bun','test','{args}']\ntest-files={patterns=['*.ts']}",
        "runner='vitest'\nlauncher=['bun']\nruntime='bun'",
        "runner='vitest'\nexecutable='tool'\nruntime='node'",
    ] {
        let (_, key, why) = fault(body);
        assert!(
            key.contains("bunfig") || key.contains("test-files") || key.contains("runtime"),
            "{body}: {key} {why}"
        );
    }
}
