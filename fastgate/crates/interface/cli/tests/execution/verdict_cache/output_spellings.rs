//! The ways to write the same `outputs` and `inputs` of a step. Each names the same files, so each
//! gives the same answer.

use super::whole::Project;
use crate::common::{commit, document, target};
use serde_json::Value;

/// A folder of the project, what Git ignores there, the file that the step makes, and the ways to
/// say so. A file `kept` that Git lists lies in each folder.
type Layout = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

const LAYOUTS: [Layout; 7] = [
    (
        "data/folder",
        "dist/",
        "dist/made",
        &[
            "dist",
            "dist/",
            "dist/*",
            "dist/**",
            "dist/made",
            "di*",
            "{dist,x}",
        ],
    ),
    // The folder that Git ignores holds the one that the step makes.
    (
        "data/below",
        "build/",
        "build/web/made",
        &["build/web", "build/web/", "build/web/**", "build/web/made"],
    ),
    (
        "data/several",
        "*/dist/",
        "one/dist/made",
        &["*/dist", "*/dist/", "*/dist/**", "one/dist"],
    ),
    ("data/file", "made", "made", &["made", "m*"]),
    // Git lists the folder and ignores all but one file in it.
    (
        "data/beside",
        "gen/*\n!gen/kept",
        "gen/made",
        &["gen", "gen/", "gen/*", "gen/**", "gen/made"],
    ),
    // The step makes folders below the one that `outputs` name.
    (
        "data/nested",
        "dist/",
        "dist/assets/js/made",
        &[
            "dist",
            "dist/",
            "dist/*",
            "dist/**",
            "dist/assets",
            "dist/assets/js/made",
        ],
    ),
    // Git names the folder below by itself.
    (
        "data/apart",
        "gen/*\n!gen/kept",
        "gen/web/made",
        &["gen", "gen/*", "gen/web"],
    ),
];

/// One target for each way to write it, behind one step that leaves a file alone which is there, and
/// the names of the targets with the files.
fn every_way() -> (Project, Vec<(String, String)>) {
    let (mut targets, mut makes, mut outputs) = (String::new(), String::new(), Vec::new());
    let (mut files, mut made) = (Vec::new(), Vec::new());
    for (folder, ignored, file, ways) in LAYOUTS {
        for (at, way) in ways.iter().enumerate() {
            let own = format!("{folder}-{at}");
            let name = own.replace('/', "-");
            let path = format!("{own}/{file}");
            targets += &format!(
                "[target.{name}]\nboundary = 'fixture'\nrunner = 'command'\nneeds = ['make']\n\
                 command = ['grep', '-q', 'good', '{path}']\n"
            );
            let into = path.rsplit_once('/').expect("a folder").0;
            makes += &format!("mkdir -p {into}; [ -e {path} ] || cat seed > {path}\n");
            outputs.push(format!("'{own}/{way}'"));
            files.push((format!("{own}/.gitignore"), format!("{ignored}\n")));
            files.push((format!("{own}/gen/kept"), "listed".to_owned()));
            made.push((name, path));
        }
    }
    let project = Project::command(&format!(
        "[boundary.fixture]\npaths = ['data/**']\n[step.make]\ncommand = ['sh', 'makes']\n\
         inputs = ['seed', 'makes']\noutputs = [{}]\n{targets}",
        outputs.join(", ")
    ));
    for (path, text) in &files {
        project.write(path, text);
    }
    project.write("makes", &makes);
    project.write("seed", "good");
    commit(project.root(), "every way to say it");
    (project, made)
}

fn run(project: &Project) -> Value {
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json", "--no-fail-fast"]).output();
    document(&out.expect("the binary runs")).0
}

/// The names of `made` whose row in `report` does not fit.
fn wrong(made: &[(String, String)], report: &Value, fits: impl Fn(&Value) -> bool) -> Vec<String> {
    let names = made.iter().map(|(name, _)| name);
    let names = names.filter(|name| !fits(target(report, name)));
    names.cloned().collect()
}

/// Only Linux sees which files a test reads.
#[cfg(target_os = "linux")]
#[test]
fn an_edit_of_what_a_step_made_is_seen_however_outputs_name_it() {
    let (project, made) = every_way();
    let first = run(&project).to_string();
    let reused = |row: &Value| !row["reused"].is_null();
    let report = run(&project);
    assert_eq!(wrong(&made, &report, reused), [""; 0], "nothing changed");
    for (_, path) in &made {
        project.write(path, "bad");
    }
    let report = run(&project);
    let red = |row: &Value| row["status"] == "failed";
    assert_eq!(wrong(&made, &report, red), [""; 0], "every file is bad now");
    assert!(
        !first.contains("FG2048"),
        "`outputs` name each file: {first}"
    );
}

/// The bound is one for all folders below the outputs of a target. Above it no folder is looked at
/// by chance: only what lies directly in an output counts, and one warning for the run says so.
#[cfg(target_os = "linux")]
#[test]
fn too_many_folders_below_an_output_are_left_out_with_a_warning() {
    let target = |name: &str| {
        format!(
            "[target.{name}]\nboundary = 'fixture'\nrunner = 'command'\nneeds = ['make']\n\
             command = ['sh', '-c', 'grep -q good data/dist/made && grep -q good data/dist/1/made']\n"
        )
    };
    let project = Project::command(&format!(
        "[boundary.fixture]\npaths = ['data/**']\n[step.make]\ncommand = ['sh', 'makes']\n\
         inputs = ['seed', 'makes']\noutputs = ['data/dist']\n{}{}",
        target("t"),
        target("u"),
    ));
    let makes = |folders: usize| {
        format!(
            "[ -e data/dist/made ] || {{ mkdir -p data/dist; cd data/dist; mkdir $(seq {folders}); \
             cp ../../seed made; cp made 1/made; }}\n"
        )
    };
    project.write(".gitignore", "/target\n/data/dist/\n");
    project.write("seed", "good");
    project.write("makes", &makes(1000));
    commit(project.root(), "as many folders as are looked at");
    let warned = |report: &Value| {
        let found = report["diagnostics"].as_array().expect("a list");
        found.iter().filter(|it| it["code"] == "FG2051").count()
    };
    let report = run(&project);
    assert_eq!(warned(&report), 0, "{report}");
    project.write("data/dist/1/made", "bad");
    let report = run(&project);
    assert_eq!(report["exit_code"], 1, "{report}");

    std::fs::remove_dir_all(project.root().join("data/dist")).expect("removed");
    project.write("makes", &makes(1001));
    commit(project.root(), "one folder more");
    let report = run(&project);
    assert_eq!(warned(&report), 1, "{report}");
    project.write("data/dist/made", "bad");
    let report = run(&project);
    assert_eq!(report["exit_code"], 1, "{report}");
}

/// A test may change what a step made, such as a cache in a bundle. Without a word on it no pass is
/// kept, and the line that the warning gives is enough, also for a file that an older pass read.
#[cfg(target_os = "linux")]
#[test]
fn a_test_that_changes_what_a_step_made_keeps_its_pass_with_the_line_it_is_given() {
    let config = |line: &str| {
        format!(
            "[boundary.fixture]\npaths = ['note', 'data/**']\n\
             [step.make]\ncommand = ['sh', '-c', 'mkdir -p data/dist; [ -e data/dist/made ] || echo one > data/dist/made']\n\
             inputs = ['seed']\noutputs = ['data/dist/**']\n\
             [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\nneeds = ['make']\n{line}"
        )
    };
    let project = Project::command(&config(""));
    let note = |more: &str| {
        let reads = "echo run >> 'GIT/ran'\ncat data/dist/made\n";
        project.write("note", &format!("{reads}{more}"));
    };
    project.write(".gitignore", "/target\n/data/dist/\n");
    project.write("data/kept", "listed");
    project.write("seed", "good");
    note("");
    commit(project.root(), "a test that reads what a step made");
    project.fresh_once("the test only reads");

    note("echo two >> data/dist/made\n");
    commit(project.root(), "the test changes it");
    let report = project.fresh("the first run that changes it").to_string();
    let line = "rewrites = [\\\"data/dist/made\\\"]";
    assert!(
        report.contains("FG6038") && report.contains(line),
        "{report}"
    );
    project.fresh("no pass was kept");

    project.configure(&config("rewrites = ['data/dist/made']\n"));
    project.fresh_once("the line says who changes it");
}

/// With a wildcard before it, a slash at the end made a glob that matched nothing.
#[test]
fn a_slash_at_the_end_of_a_glob_names_the_folder() {
    for (inputs, outputs) in [
        ("lib/*/src/", "data/one/dist"),
        ("lib/*/src", "data/*/dist/"),
        ("lib/*/src", "data/*/dist"),
    ] {
        let project = Project::command(&format!(
            "[boundary.fixture]\npaths = ['note', 'data/**']\n\
             [step.make]\ncommand = ['sh', '-c', 'rm -rf data/one/dist; mkdir -p data/one/dist; \
             cat lib/one/src/text > data/one/dist/made']\ninputs = ['{inputs}']\noutputs = ['{outputs}']\n\
             [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\n\
             needs = ['make']\nreads = ['data/one/dist/made']\n"
        ));
        project.write(".gitignore", "/target\ndist/\n");
        project.write("data/one/kept", "listed");
        project.write("lib/one/src/text", "one");
        project.write("note", "echo run >> 'GIT/ran'\ncat data/one/dist/made\n");
        commit(project.root(), "a step over several folders");
        project.fresh("the file is new");
        for text in ["two", "three"] {
            project.write("lib/one/src/text", text);
            project.fresh_once(&format!("{text}, {inputs} and {outputs}"));
        }
    }
}
