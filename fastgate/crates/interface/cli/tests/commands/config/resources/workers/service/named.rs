//! What a line of a service names counts, wherever the word stands and in whichever form.
use super::*;

const SERVICES: &str = r#"env: { EVENTS: 'ROOT' }
services:
  lower:
    run: [sh, -c, 'echo lower one >> "$EVENTS/log"', build, image]
    cleanup: [sh, tools/end.sh]
  top:
    depends-on: [lower]
    env: { SEED: '{project}/seed' }
    run: [sh, -c, 'echo top one >> "$EVENTS/log"', start, '{project}/mig:/data:ro', --file=conf/a.conf, '{project}/tools/init.sh:/init.sh']
    cleanup: [sh, -c, 'true', late.txt]
    export: [SEED]
"#;

const CHECKS: &str = "\
paths: ['api/**']
custom:
  t:
    type: test
    run: [sh, -c, 'echo test one >> \"$EVENTS/log\"']
    env: { EVENTS: 'ROOT' }
    reads: []
    resources: [named.top]
";

const FILES: [(&str, &str); 12] = [
    ("api/code", ""),
    ("image/deep/word", ""),
    ("tools/end.sh", ". tools/end_part.sh\n"),
    ("tools/end_part.sh", "true\n"),
    ("tools/init.sh", "sh tools/init_part.sh\n"),
    ("tools/init_part.sh", "true\n"),
    ("seed/rows", ""),
    ("mig/1.sql", ""),
    ("mig.sql", ""),
    ("conf/a.conf", ""),
    ("conf/b.conf", ""),
    ("late.txt", ""),
];

#[test]
fn what_a_line_of_a_service_names_brings_its_groups_back_and_starts_it_anew() {
    project(CHECKS, &FILES, |p, state, env| {
        let root = p.dir.path();
        common::write(root, ".gitignore", "*.log\n");
        let services = SERVICES.replace("ROOT", state.to_str().unwrap());
        common::write(root, ".fastgate/resources/named.yaml", &services);
        common::commit(root, "services whose lines name files");
        let ask = |words: &[&str]| {
            let (doc, out) = p.json(&[words, &["--json"]].concat(), env);
            assert!(out.status.success(), "{words:?}: {doc:#} {}", stderr(&out));
            ["lower", "top", "test"].map(|word| said(state, word).len())
        };
        let mut before = ask(&["run"]);
        assert_eq!(before, [1, 1, 1]);
        let mut wrong = Vec::new();
        for (file, starts) in [
            // A folder with all that Git does not ignore, also in the service below.
            ("image/deep/word", [1, 1, 1]),
            ("image/new", [1, 1, 1]),
            // A script behind a script counts too, also of one that a container gets.
            ("tools/end_part.sh", [1, 1, 1]),
            ("tools/end.sh", [1, 1, 1]),
            ("tools/init_part.sh", [0, 1, 1]),
            // In `env`, before a colon, behind an equals sign, and in the line that ends it.
            ("seed/rows", [0, 1, 1]),
            ("mig/1.sql", [0, 1, 1]),
            ("conf/a.conf", [0, 1, 1]),
            ("late.txt", [0, 1, 1]),
            ("image/left.log", [0; 3]),
            ("mig.sql", [0; 3]),
            ("conf/b.conf", [0; 3]),
        ] {
            common::write(root, file, "true # other\n");
            let gate = ask(&["run", "--delta", "HEAD"]);
            let run = ask(&["run"]);
            let more: Vec<_> = gate
                .iter()
                .zip(before)
                .map(|(now, was)| now - was)
                .collect();
            if more != starts || run != gate {
                wrong.push(format!("{file}: {more:?} and not {starts:?}, then {run:?}"));
            }
            before = run;
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

/// Nobody can see which files a program opens, whether or not it is a script.
#[test]
fn a_service_without_reads_is_told_whatever_its_commands_are() {
    project(CHECKS, &[("api/code", "")], |p, state, env| {
        let root = p.dir.path();
        let service = |lines: &str| {
            let services = "env: { EVENTS: 'ROOT' }\nservices:\n  top:\n    export: [SEED]\n    \
                 env: { SEED: a }\n    cleanup: ['true']\n";
            let services = services.replace("ROOT", state.to_str().unwrap());
            let services = format!("{services}    {lines}\n");
            common::write(root, ".fastgate/resources/named.yaml", &services);
            let (doc, out) = p.json(&["check", "--json"], env);
            assert!(out.status.success(), "{doc:#}");
            let all = doc["diagnostics"].as_array().unwrap().iter();
            let told = all.filter(|one| one["code"] == "FG2062");
            told.map(|one| one["cause"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for (lines, says) in [
            ("run: [tool, api]", Some("can't see what they open")),
            ("run: [tool, '{project}:/work']", Some("the whole project")),
            ("run: [tool, .]", Some("the whole project")),
            ("run: [tool, .]\n    reads: []", None),
            ("run: [tool, api]\n    reads: [api/**]", None),
        ] {
            let told = service(lines);
            assert_eq!(told.len(), usize::from(says.is_some()), "{lines}: {told:?}");
            let named = told
                .iter()
                .zip(says)
                .all(|(cause, says)| cause.contains(says));
            assert!(named, "{lines}: {told:?}");
        }
    });
}

/// A script can open more than its line names, so each one is told once, whichever line of the
/// service runs it. One in the folder for scripts never is. No command starts.
#[test]
fn check_tells_each_script_of_a_service_once_and_starts_none() {
    const SERVICE: &str = "\
services:
  top:
    env: { SEED: a }
    run: [[./direct], [sh, shell.sh], [sh, -c, 'python3 nested.py'], [cat, data.sh], [sh, .fastgate/resources/scripts/inside.sh]]
    ready: [sh, shell.sh]
    cleanup: [sh, cleanup.sh]
    export: [SEED]
";
    project(CHECKS, &[("api/code", "")], |p, _, env| {
        let root = p.dir.path();
        common::write(root, ".fastgate/resources/named.yaml", SERVICE);
        common::write(root, ".fastgate/resources/scripts/inside.sh", "exit 0");
        for file in ["direct", "shell.sh", "nested.py", "data.sh", "cleanup.sh"] {
            common::write_script(&root.join(file), "#!/bin/sh\ntouch invoked\n");
        }
        let (doc, out) = p.json(&["check", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        assert!(!root.join("invoked").exists());
        let all = doc["diagnostics"].as_array().unwrap().iter();
        let told = all.filter(|one| one["code"] == "FG2062");
        let told: Vec<_> = told.map(|one| one["cause"].as_str().unwrap()).collect();
        for script in ["direct", "shell.sh", "nested.py", "cleanup.sh"] {
            let runs = format!("`named.top` runs the script `{script}`");
            let of = told.iter().filter(|cause| cause.contains(&runs));
            assert_eq!(of.count(), 1, "{script}: {told:#?}");
        }
        assert_eq!(told.len(), 4, "{told:#?}");
    });
}

/// Then every file may be the one, unless the author said what the service opens.
#[test]
fn a_name_built_at_run_time_counts_every_file_only_without_reads() {
    let script = "name=$(cat which).sh\nsh tools/$name\n";
    for (reads, more) in [("", 1), ("    reads: []\n", 0)] {
        let files = [
            ("tools/start.sh", script),
            ("tools/part.sh", ""),
            ("which", "part\n"),
            ("far", ""),
        ];
        project(CHECKS, &files, |p, state, env| {
            let root = p.dir.path();
            let service = "    env: { SEED: a }\n    run: [sh, tools/start.sh]\n    \
                 cleanup: ['true']\n    export: [SEED]\n";
            let services = format!("services:\n  top:\n{service}{reads}");
            common::write(root, ".fastgate/resources/named.yaml", &services);
            common::commit(root, "a script that builds a name");
            let ask = || {
                let (doc, out) = p.json(&["run", "--delta", "HEAD", "--json"], env);
                assert!(out.status.success(), "{doc:#} {}", stderr(&out));
                said(state, "test").len()
            };
            let all = p.json(&["run", "--json"], env).0;
            assert_eq!(said(state, "test").len(), 1, "{all:#}");
            common::write(root, "far", "other\n");
            assert_eq!(ask(), 1 + more, "`{reads}`");
        });
    }
}
