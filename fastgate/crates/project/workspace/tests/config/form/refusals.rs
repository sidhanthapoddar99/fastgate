//! What a project of `.fastgate/` is refused for: each fault names its file and line, and says what
//! to write instead.

use super::Project;

const API: &str = ".fastgate/boundaries/api.yaml";
const CORE: &str = ".fastgate/boundaries/core.yaml";
const MAIN: &str = super::MAIN;
const RUST: &str = ".fastgate/languages/rust.yaml";
const PYTHON: &str = ".fastgate/languages/python.yaml";
const MAKE: &str = ".fastgate/recipes/make.yaml";
const DATA: &str = ".fastgate/resources/data.yaml";

/// One file that is wrong, the line of the mistake, and what the only fault says.
type Case = (&'static str, &'static str, u32, &'static str);

const PLACES: &[Case] = &[
    (
        ".fastgate/boundaries/api.yml",
        "paths: [api/**]\n",
        0,
        "holds files that end in `.yaml`",
    ),
    (
        ".fastgate/boundries/api.yaml",
        "",
        0,
        "a folder here is one of languages, recipes",
    ),
    (
        ".fastgate/api.yaml",
        "",
        0,
        "a file here is fastgate.yaml or skip.yaml",
    ),
    (
        ".fastgate/languages/ruby.yaml",
        "",
        0,
        "fastgate knows no language `ruby`",
    ),
    (".fastgate/ci/a.yaml", "", 0, "a folder here is one of"),
    (
        API,
        "paths: [api/**]\npaths: [b/**]\n",
        2,
        "duplicate YAML key `paths`",
    ),
    (
        API,
        "paths: &all [api/**]\n",
        1,
        "YAML anchors and aliases are not allowed",
    ),
    (API, "paths: [api/**\n", 2, "expected ',' or ']'"),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { files: [a/{b,c}.py] }\n",
        4,
        "needs quotes",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  a: { type: test, run: [x, {seed}] }\n",
        3,
        "write it in quotes: \"{seed}\"",
    ),
    (
        API,
        "paths:\n  - api/**\n   - core/** # both\n",
        3,
        "YAML reads `- core/**` as a part of the text above it. Look at the indentation of this line",
    ),
    (
        API,
        "paths:\n  - api/**\n    core/**\n",
        2,
        "goes on in line 3: look at the indentation of that line",
    ),
    (
        API,
        "paths: [api/**]\ntest:\n  unit:\n   files: [a.py]\n    limit: 9m\n",
        5,
        "did not find expected key. Look at the indentation of this line",
    ),
    (
        API,
        "paths:\n  - api/**\n - core/**\n",
        3,
        "Look at the indentation of this line",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\n  root: api\n",
        3,
        "Look at the indentation of this line. A text with `: ` in it needs quotes",
    ),
    (
        MAIN,
        "boundaries: { a: b }\n",
        1,
        "each has a file of its own",
    ),
    (
        MAIN,
        "reserve: { cpu: 2 }\n",
        1,
        "`reserve` belongs to the computer",
    ),
];

const WORDS: &[Case] = &[
    (
        API,
        "paths: [api/**]\nuess: [core]\n",
        2,
        "unknown key `api.uess`; did you mean `uses`?",
    ),
    (API, "uses: []\n", 1, "`api.paths` is required"),
    (
        API,
        "paths: [api/**]\nlanguage: rust\ntest:\n  unit: { needs: [a] }\n",
        4,
        "write `recipes`, `resources` or `after`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: rust\ntest:\n  unit: { args: [a] }\n",
        4,
        "words for the tool are called `flags`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: rust\nthreads: 4\n",
        3,
        "write `parallel`",
    ),
    (
        API,
        "paths: [api/**]\ntimeout: 4s\n",
        2,
        "`timeout` is called `limit`",
    ),
    (
        API,
        "paths: [api/**]\nbudget: 4s\n",
        2,
        "`budget` is called `case-limit`",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  a: { type: test, runs: [x] }\n",
        3,
        "`runs` is called `run`",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  a: { run: [x] }\n",
        3,
        "`api.custom.a.type` is required",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  a: { type: test }\n",
        3,
        "`api.custom.a.run` is required",
    ),
    (
        API,
        "paths: [api/**]\nlimit: 4 parsecs\n",
        2,
        "is not a duration",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: ruby\n",
        2,
        "`ruby` is not allowed; use one of `rust`",
    ),
    (MAKE, "runs: [x]\n", 1, "`runs` is called `run`"),
    (
        MAKE,
        "run: [x]\nneeds: [types]\n",
        2,
        "`needs` is gone: write `recipes`",
    ),
    (
        MAKE,
        "blocks:\n  a: { run: [x], needs: [b] }\n  b: { run: [x] }\n",
        2,
        "write `depends-on`",
    ),
    (MAKE, "command: [x]\n", 1, "`command` is called `run`"),
    (
        MAKE,
        "run: [x]\ninputs: [a]\n",
        2,
        "`inputs` is called `reads`",
    ),
    (
        MAKE,
        "run: [x]\noutputs: [a]\n",
        2,
        "`outputs` is called `writes`",
    ),
    (
        MAKE,
        "run: [x]\nfilter: a\n",
        2,
        "unknown key `recipes.make.filter`",
    ),
    (
        API,
        "paths: [api/**]\ntarget: { unit: {} }\n",
        2,
        "write a group under `test`, or a command under `custom`",
    ),
    (
        MAIN,
        "target: { unit: {} }\n",
        1,
        "in a file of `.fastgate/boundaries/`",
    ),
    (
        API,
        "paths: [api/**]\nrunner: pytest\n",
        2,
        "write `language`, which brings its tools",
    ),
    (
        API,
        "paths: [api/**]\ncwd: api\n",
        2,
        "`cwd` is called `root`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { runner: pytest }\n",
        4,
        "`runner` is called `tool`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { selection: opt-in }\n",
        4,
        "`selection` is called `when`: `opt-in` is `asked` now",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { cache-inputs: never }\n",
        4,
        "`cache-inputs` is called `reuse`: `never` is `false` now",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { filter: a }\n",
        4,
        "`filter` is called `only`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { command: [a] }\n",
        4,
        "write a command under `custom`, with `run`",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], stop: [y] }\n",
        2,
        "`stop` is called `cleanup`",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], needs: [b] }\n",
        2,
        "write `depends-on`",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], root: web }\n",
        2,
        "start in the project's main folder",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], rot: web }\n",
        2,
        "allowed here: ",
    ),
    (MAIN, "checks: { tier: fast }\n", 1, "there are no tiers"),
    (
        MAIN,
        "strict: [outside-boundaries]\n",
        1,
        "use one of `unowned-code`",
    ),
    (
        MAIN,
        "quiet: [unowned-code]\n",
        1,
        "`quiet` is gone: remove it, and ignore each kind of warning with `fastgate improve set",
    ),
];

const NAMES: &[Case] = &[
    (
        API,
        "paths: [api/**]\nuses: [croe]\n",
        2,
        "no boundary is called `croe`; did you mean `core`?",
    ),
    (
        API,
        "paths: [api/**]\nuses: [Core]\n",
        2,
        "did you mean `core`?",
    ),
    (
        API,
        "paths: [api/**]\nrecipes: [tpyes]\n",
        2,
        "did you mean `types`?",
    ),
    (
        API,
        "paths: [api/**]\nrecipes: [types.a]\n",
        2,
        "recipe `types` has no blocks",
    ),
    (
        API,
        "paths: [api/**]\nresources: [store.srever]\n",
        2,
        "only `store.server`",
    ),
    (
        API,
        "paths: [api/**]\nresources: [store.srever]\nlanguage: rust\n",
        2,
        "only `store.server`",
    ),
    (
        API,
        "paths: [api/**]\nresources: [stoer]\n",
        2,
        "did you mean `store`?",
    ),
    (
        MAKE,
        "run: [x]\nrecipes: [tpyes]\n",
        2,
        "there is: make, types",
    ),
    (
        MAKE,
        "blocks:\n  a: { run: [x], depends-on: [c] }\n  b: { run: [x] }\n",
        2,
        "there is: make.a, make.b",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], depends-on: [c] }\n  b: { run: [x] }\n",
        2,
        "`data.c`",
    ),
    (
        CORE,
        "paths: [core/**]\nuses: [web]\n",
        2,
        "in a circle: core → web → core",
    ),
    (
        MAKE,
        "blocks:\n  a: { run: [x], depends-on: [b] }\n  b: { run: [x], depends-on: [a] }\n",
        2,
        "make.a → make.b → make.a",
    ),
    (
        DATA,
        "services:\n  a: { run: [x], depends-on: [b] }\n  b: { run: [x], depends-on: [a] }\n",
        2,
        "data.a → data.b → data.a",
    ),
    (MAKE, "run: [x]\nrecipes: [make]\n", 2, "make → make"),
    (
        API,
        "paths: [api/**]\nenv: { A: \"{B}\" }\ncustom:\n  a: { type: test, run: [x] }\n",
        2,
        "nothing gives `{B}` a value",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  a: { type: test, run: [x, \"{B}\"] }\n",
        3,
        "nothing gives `{B}` a value",
    ),
];

/// Options where they mean nothing.
const OPTIONS: &[Case] = &[
    (
        API,
        "paths: [api/**]\ncustom:\n  own: { type: check, reads: [], resources: [store], run: [look] }\n",
        3,
        "a service is for tests",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  own: { type: test, reads: [], resources: [store], run: [look, '{PORT}'] }\n",
        3,
        "gets that as a variable",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  own: { type: check, reads: [], each: ['api/*'], run: [look] }\n",
        3,
        "give it `{file}`",
    ),
    (
        API,
        "paths: [api/**]\ntest: { unit: {} }\n",
        2,
        "needs the `language` of the boundary",
    ),
    (
        API,
        "paths: [api/**]\nlint: { flags: [-x] }\n",
        2,
        "else use `custom`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\nlint: { platform: x }\n",
        3,
        "only Rust has `platform`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\nplatform: x\n",
        3,
        "only Rust has a `platform`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntarget-dir: x\n",
        3,
        "only Rust has a `target-dir`",
    ),
    (
        API,
        "paths: [api/**]\nroot: api\ncustom:\n  own: { type: test, run: [look] }\n",
        2,
        "Write `root` in the `custom`",
    ),
    (
        API,
        "paths: [api/**]\nrecipes: [types]\ncustom:\n  own: { type: test, run: [look] }\n",
        2,
        "this boundary has none. Write it in the `custom`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: rust\ntest: false\nresources: [store]\n",
        4,
        "this boundary has none. Write it in the `custom`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest:\n  unit: { features: [a] }\n",
        4,
        "is for rust, not for python",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: rust\ntest:\n  unit: { files: [a] }\n",
        4,
        "use `packages`",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: javascript\ntypecheck: true\n",
        3,
        "JavaScript has no type check",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: go\nlint: true\n",
        3,
        "go has no lint in fastgate yet",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\nformat: true\n",
        3,
        "python has no format in fastgate yet",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: rust\nlint: { resources: [store] }\n",
        3,
        "lint waits for nothing",
    ),
    (
        API,
        "paths: [api/**]\nlanguage: python\ntest: { unit: { resources: [{ store: { refresh: each-test } }] } }\n",
        3,
        "many tests in one program",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  own: { type: test, reads: [], run: [look], resources: [{ plain: { refresh: true } }] }\n",
        3,
        "`plain.server` has no `refresh`",
    ),
    (
        API,
        "paths: [api/**]\ncustom:\n  own: { type: test, reads: [], run: [look], resources: [{ plain: { refresh: each-test } }] }\n",
        3,
        "`plain.server` has no `refresh`",
    ),
    (
        DATA,
        "services:\n  a: { export: [A], env: { A: b } }\n",
        2,
        "`data.a` has nothing to do",
    ),
    (RUST, "tools: { lint: clippy }\n", 1, "there is no `tools`"),
    (
        PYTHON,
        "tools: { lint: oxlint }\n",
        1,
        "oxlint can't lint python; it uses ruff",
    ),
    (PYTHON, "tools: { test: nose }\n", 1, "run with `pytest`"),
];

#[test]
fn each_mistake_is_told_once_at_its_place_with_the_way_out() {
    let mut wrong = Vec::new();
    for (file, text, line, says) in [PLACES, WORDS, NAMES, OPTIONS].concat() {
        let others = [
            (CORE, "paths: [core/**]\n"),
            (
                ".fastgate/boundaries/web.yaml",
                "paths: [web/**]\nuses: [core]\n",
            ),
            (
                ".fastgate/recipes/types.yaml",
                "run: [types]\nwrites: [t.d.ts]\n",
            ),
            (
                ".fastgate/resources/store.yaml",
                "services:\n  server: { run: [x], reads: [], refresh: [y], cleanup: [z], request: { PORT: port }, export: [PORT] }\n",
            ),
            (
                ".fastgate/resources/plain.yaml",
                "services:\n  server: { run: [x], reads: [], cleanup: [z], export: [A], env: { A: b } }\n",
            ),
            (
                "api/Cargo.toml",
                "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
            ),
            ("api/tests/test_a.py", ""),
            (file, text),
        ];
        let project = Project::new(&others);
        let faults = project
            .load()
            .map_or_else(|faults| super::texts(&faults), |_| Vec::new());
        // A folder in the wrong place is told instead of the file in it.
        let at = |fault: &String| match line {
            0 => fault.contains(file.rsplit_once('/').expect("a folder").0),
            line => fault.contains(&format!("{file}:{line}: ")),
        };
        if faults.len() != 1 || !at(&faults[0]) || !faults[0].contains(says) {
            wrong.push(format!(
                "{file} {text:?}\n  wants line {line}, {says:?}\n  {}",
                faults.join("\n  ")
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn two_boundaries_whose_names_differ_only_in_case_name_both_files() {
    let faults = Project::new(&[
        (API, "paths: [a/**]\n"),
        (".fastgate/boundaries/Api.yaml", "paths: [b/**]\n"),
    ])
    .faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("Api.yaml") && faults[0].contains("api.yaml"),
        "{faults:?}"
    );
}

/// Only a copy for each test stays behind, so a service that no group asks for one says nothing.
#[test]
fn copies_that_nothing_removes_are_told_once() {
    let warnings = |fresh: &str| {
        let unit = format!("unit: {{ resources: [{{ store.server: {{ refresh: {fresh} }} }}] }}");
        let project = Project::new(&[
            (
                "api/Cargo.toml",
                "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
            ),
            (
                API,
                &format!("paths: [api/**]\nlanguage: rust\ntest:\n  {unit}\n"),
            ),
            (
                ".fastgate/resources/store.yaml",
                "services:\n  server: { run: [x], reads: [], refresh: [y], cleanup: [z], request: { PORT: port }, export: [PORT] }\n",
            ),
        ]);
        let told = super::texts(&project.loaded().warnings);
        told.iter()
            .filter(|text| text.contains("so its copies stay"))
            .count()
    };
    assert_eq!((warnings("each-test"), warnings("true")), (1, 0));
}

/// What can change a result belongs to the project, and a key of a newer fastgate is no reason to
/// stop an older one.
#[test]
fn the_home_takes_only_what_changes_no_result() {
    let project = || Project::new(&[(API, "paths: [a/**]\n")]);
    for (file, text, says) in [
        (
            "fastgate.yaml",
            "checks: { reuse: false }\n",
            "`checks.reuse` can change a result",
        ),
        (
            "fastgate.yaml",
            "strict: [unowned-code]\n",
            ".fastgate/fastgate.yaml",
        ),
        (
            "languages/python.yaml",
            "case-limit: 4s\n",
            ".fastgate/languages/python.yaml",
        ),
        (
            "fastgate.yaml",
            "checks: { limit: soon }\n",
            "is not a duration",
        ),
    ] {
        let faults = project().home(&[(file, text)]).faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(
            faults[0].contains(&format!("{file}:1: ")) && faults[0].contains(says),
            "{faults:?}"
        );
    }
    let rust = project().home(&[("languages/rust.yaml", "target-dir: 7\nwarp: 9\n")]);
    assert!(
        rust.loaded()
            .warnings
            .iter()
            .any(|told| told.cause.contains("warp"))
    );
    let loaded = project().home(&[("fastgate.yaml", "warp: 9\n")]).loaded();
    assert!(
        super::texts(&loaded.warnings)
            .iter()
            .any(|text| text.contains("warp"))
    );
}

/// How much memory a service gets is a matter of the computer, so only its home says it.
#[test]
fn the_memory_of_every_service_is_a_size_in_the_home_alone() {
    let api = (API, "paths: [api/**]\n");
    let memory = |size: &str| format!("resources: {{ container-memory: {size} }}\n");
    let home = |size: &str| Project::new(&[api]).home(&[("fastgate.yaml", &memory(size))]);
    for size in ["0MiB", "50%", "invalid"] {
        let faults = home(size).faults();
        let place = "fastgate.yaml:1: `resources.container-memory`: use a positive size";
        assert!(
            faults.len() == 1 && faults[0].contains(place),
            "{size}: {faults:?}"
        );
    }
    let loaded = home("256MiB").loaded();
    assert_eq!(loaded.container_memory(), Some(256 << 20));
    let told = super::texts(&loaded.warnings);
    assert!(
        !told.iter().any(|text| text.contains("container-memory")),
        "{told:?}"
    );
    let faults = Project::new(&[api, (MAIN, &memory("256MiB"))]).faults();
    let place = format!("{MAIN}:1: unknown key `resources`");
    assert!(
        faults.len() == 1 && faults[0].contains(&place),
        "{faults:?}"
    );
}

/// The files of `local/` win over the project's, and the command line wins over both. A list and a
/// value are replaced, and a table keeps what the higher level leaves out.
#[test]
fn a_higher_level_replaces_values_and_lists_and_adds_to_tables() {
    let text = "paths: [api/**]\nlimit: 9m\nenv: { A: low, B: low }\nreads: [low, both]\n\
                custom:\n  a: { type: test, run: [low], reads: [] }\n";
    let local = "limit: 5m\nenv: { B: high }\nreads: [high]\n";
    let project = Project::new(&[(API, text), (".fastgate/local/boundaries/api.yaml", local)]);
    let told = |loaded: &fastgate_workspace::config::Loaded| {
        let target = &loaded.project.target["api.a"].value;
        let reads = target.reads.iter().map(|at| at.value.as_str());
        let reads = reads.collect::<Vec<_>>().join(" ");
        let env = target
            .env
            .iter()
            .map(|(name, at)| format!("{name}={}", at.value));
        let env = env.collect::<Vec<_>>().join(" ");
        let limit = target.timeout.as_ref().map(|at| at.value.clone());
        (limit.unwrap_or_default(), env, reads)
    };
    let of =
        |limit: &str, env: &str, reads: &str| (limit.to_owned(), env.to_owned(), reads.to_owned());
    assert_eq!(told(&project.loaded()), of("5m", "A=low B=high", "high"));
    let set = project.set(&["api.limit=1m", "api.env.A=set"]);
    let set = set.unwrap_or_else(|faults| panic!("{:?}", super::texts(&faults)));
    assert_eq!(told(&set), of("1m", "A=set B=high", "high"));
}

#[test]
fn a_set_that_names_nothing_is_a_fault_with_the_nearest_key() {
    let project = Project::new(&[(API, "paths: [api/**]\n")]);
    for (set, says) in [
        ("checks.limt=4m", "did you mean `limit`?"),
        (
            "apx.limit=4m",
            "`apx` is no key of `fastgate.yaml` and no boundary",
        ),
        ("checks.limit=soon", "is not a duration"),
        ("reserve.warp=1", "belongs to the computer"),
    ] {
        let faults = project.set(&[set]).map(|_| ()).expect_err(set);
        let faults = super::texts(&faults);
        assert!(
            faults.len() == 1 && faults[0].contains(says),
            "{set}: {faults:?}"
        );
    }
}

/// A report and the history keep the refusal, and the value can hold a secret.
#[test]
fn a_refused_set_names_its_key_and_never_its_value() {
    let project = Project::new(&[(API, "paths: [api/**]\n")]);
    for (set, named) in [
        (
            "apx.env.API_TOKEN=s3cr3t-value",
            "`--set apx.env.API_TOKEN`: ",
        ),
        ("api.env[0]=s3cr3t-value", "`--set api.env[0]`: "),
        ("reserve.warp=s3cr3t-value", "`--set reserve.warp`: "),
        ("=s3cr3t-value", "`--set`: "),
        ("s3cr3t-value", "`--set`: "),
    ] {
        let faults = project.set(&[set]).map(|_| ()).expect_err(set);
        let said = super::texts(&faults);
        assert!(
            said.len() == 1 && said[0].starts_with(named),
            "{set}: {said:?}"
        );
        assert!(!format!("{faults:?}").contains("s3cr3t"), "{faults:?}");
    }
}
