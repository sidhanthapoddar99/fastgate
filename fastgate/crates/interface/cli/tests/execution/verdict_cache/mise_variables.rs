//! The variables that mise sets for a tool behind its shims. A shim is the same file whatever they
//! are, and what decides them can lie above the checkout or in a file that nobody but mise may open.

use super::managers::{project, runs, runs_all};
use super::whole::{Project, why};
use crate::common::tools::{TOOL, Tools};
use crate::common::{files_with, guard_off, stdout, write_script};

const ASKS: &str = "env --json";

/// The file is not there, so a look that opened it would keep no pass.
#[test]
fn a_variable_that_mise_sets_from_a_file_of_its_own_misses_when_it_changes() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let config = "[env]\n_.file = 'variables.toml'\n";
    tools.configures(config, &["variables.toml"]);
    tools.sets("{\"FLAVOUR\": \"made-up-pa55word\"}");
    runs(&project, &tools, "fresh");
    let report = runs(&project, &tools, "reused");
    assert_eq!(tools.count("mise", ASKS), 1, "{}", tools.read("mise"));
    assert!(!report.to_string().contains("made-up-pa55word"));

    tools.sets("{\"FLAVOUR\": \"made-up-0ther\"}");
    let report = runs(&project, &tools, "fresh");
    let why = why(&report);
    assert!(why.contains("(changed: toolchain)"), "{why}");
    runs(&project, &tools, "reused");
    for value in ["made-up-pa55word", "made-up-0ther"] {
        let kept = files_with(project.sample.home.path(), value);
        assert_eq!(kept, Vec::<std::path::PathBuf>::new(), "{value}");
    }

    // Mise sets nothing any more, which is another change.
    tools.configures("[tools]\nnode = '22'\n", &[]);
    runs(&project, &tools, "fresh");
    assert_eq!(tools.count("mise", ASKS), 0, "nothing sets a variable");
}

/// Mise tells what it sets, and not what it takes away.
#[test]
fn a_variable_that_mise_takes_away_counts() {
    if guard_off() {
        return;
    }
    let project = Project::command(
        "[target.t]\nrunner = 'command'\ncommand = ['true']\nenv = { FLAVOUR = 'one' }\n",
    );
    let tools = Tools::new();
    tools.sets("{\"OTHER\": \"one\"}");
    tools.configures("[env]\nOTHER = 'one'\n", &[]);
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    tools.configures("[env]\nOTHER = 'one'\nFLAVOUR = false\n", &[]);
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// A value with the time in it would let no run reuse a pass. It counts by its name, as under a
/// `wrap`, and the other values count as they are.
#[test]
fn a_variable_with_another_value_at_each_start_counts_by_its_name() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    tools.configures("[env]\nAT = '{{ now() }}'\nFLAVOUR = 'one'\n", &[]);
    tools.sets("{\"AT\": \"PID\", \"FLAVOUR\": \"one\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    tools.sets("{\"AT\": \"PID\", \"FLAVOUR\": \"two\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// Two targets and both looks of a run share what mise answered, and the config files are read without
/// a wait of their own. A target with variables of its own can get another answer.
#[test]
fn targets_with_the_same_variables_share_what_mise_answered() {
    if guard_off() {
        return;
    }
    let target = |(name, env): (&str, &str)| {
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['true']\nenv = {{ {env} }}\n")
    };
    let targets = [("t", ""), ("u", ""), ("own", "OWN = 'one'")];
    let project = Project::command(&targets.map(target).concat());
    let (tools, names) = (Tools::new(), targets.map(|(name, _)| name));
    tools.configures("[env]\nFLAVOUR = '{{ config_root }}/one'\n", &[]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    runs_all(&project, &tools, &names, "fresh");
    runs_all(&project, &tools, &names, "reused");
    for words in ["bin-paths", "config ls --json", ASKS] {
        assert_eq!(tools.count("mise", words), 2, "{}", tools.read("mise"));
    }
    tools.sets("{\"FLAVOUR\": \"two\"}");
    runs_all(&project, &tools, &names, "fresh");
}

/// A recipe and a program before a `wrap` start behind the shims too, also where the target's own
/// command finds none of them.
#[test]
fn what_mise_sets_counts_for_a_step_and_before_a_wrap() {
    if guard_off() {
        return;
    }
    let system = "'env', 'PATH=/usr/bin:/bin'";
    let before = format!("wrap = ['lang', {system}]\n");
    for recipe in [true, false] {
        let project = if recipe {
            Project::yaml(
                &[
                    (
                        ".fastgate/resources/s.yaml",
                        "services:\n  main:\n    run: [lang, 'true']\n    reads: []\n    \
                         cleanup: ['true']\n",
                    ),
                    (
                        ".fastgate/boundaries/fixture.yaml",
                        "paths: ['**']\ncustom:\n  t:\n    type: test\n    run: ['true']\n    \
                         reads: []\n    wrap: [env, 'PATH=/usr/bin:/bin']\n    \
                         resources: [s.main]\n",
                    ),
                ],
                "fixture.t",
            )
        } else {
            Project::command(&format!(
                "[target.t]\nrunner = 'command'\ncommand = ['true']\n{before}"
            ))
        };
        let tools = Tools::new();
        tools.stand_in("lang");
        write_script(&tools.dir().join("one/lang"), "#!/bin/sh\nexec \"$@\"\n");
        tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
        tools.sets("{\"FLAVOUR\": \"one\"}");
        runs_all(&project, &tools, &[project.target], "fresh");
        runs_all(&project, &tools, &[project.target], "reused");
        tools.sets("{\"FLAVOUR\": \"two\"}");
        runs_all(&project, &tools, &[project.target], "fresh");
    }
}

/// Mise that cannot tell what it sets leaves nothing to compare. The run says so, and shows nothing of
/// what mise printed, which can be a line of a file with variables.
#[test]
fn a_mise_that_does_not_tell_its_variables_stores_no_pass() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let set = "{\"FLAVOUR\": \"one\"}";
    tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
    let configs = tools.read("configs");
    for (sets, configs, silent) in [
        ("made-up-line", &*configs, "env --json` did not answer"),
        (set, "", "config ls --json` did not succeed"),
    ] {
        tools.sets(sets);
        tools.write("configs", configs);
        if configs.is_empty() {
            std::fs::remove_file(tools.dir().join("configs")).unwrap();
        }
        runs(&project, &tools, "fresh");
        let mut command = project.sample.kept_command();
        let out = command.env("PATH", &tools.path).args(["run", "t"]).output();
        let out = out.unwrap();
        let text = stdout(&out) + &String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("FG4026") && text.contains(silent), "{text}");
        for hidden in ["made-up-line", "No such file"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    tools.write("configs", &configs);
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// A mise before 2024.10.8 cannot list its config files, and says so by its usage. It still says what
/// it sets, so passes are kept and an edit counts. A mise that says nothing, or ends the same way for
/// another reason, is a mise that failed.
#[test]
fn a_mise_too_old_to_list_its_config_files_is_asked_for_its_variables() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let old = "error: unexpected argument '--json' found\n\nUsage: mise config ls [OPTIONS]\n";
    tools.lists_no_configs(old);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    runs(&project, &tools, "fresh");
    let report = runs(&project, &tools, "reused");
    assert_eq!(report["diagnostics"], serde_json::json!([]), "{report:#}");
    tools.sets("{\"FLAVOUR\": \"two\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");

    tools.lists_no_configs("error: a required argument is missing\n");
    for _ in 0..2 {
        runs(&project, &tools, "fresh");
    }
    std::fs::remove_file(tools.dir().join("usage")).unwrap();
    tools.write("configs", "");
    for _ in 0..2 {
        runs(&project, &tools, "fresh");
    }
}

/// In a new checkout, mise reads no config file before somebody trusts it. The run names the file and the
/// command, and nothing else of what mise printed. A pass comes with the trust.
#[test]
fn a_config_file_that_mise_does_not_trust_is_named_with_the_command_that_trusts_it() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    tools.write("local.toml", "[env]\nFLAVOUR = 'one'\n");
    let file = tools.dir().join("local.toml").display().to_string();
    tools.lists_no_configs(&format!(
        "mise ERROR error parsing config file: {file}: made-up-line\nmise ERROR Config files in {file} \
         are not trusted.\nTrust them with `mise trust`. See https://mise.jdx.dev for more.\n"
    ));
    runs(&project, &tools, "fresh");
    let report = runs(&project, &tools, "fresh");
    let [told] = &report["diagnostics"].as_array().unwrap()[..] else {
        panic!("one warning: {report:#}");
    };
    assert_eq!(told["code"], "FG4026", "{told:#}");
    assert_eq!(told["next"], format!("mise trust {file}"), "{told:#}");
    let cause = told["cause"].as_str().unwrap();
    let because =
        format!("config ls --json` did not succeed, because mise does not trust `{file}`");
    assert!(cause.contains(&because), "{cause}");
    assert!(!report.to_string().contains("made-up-line"), "{report:#}");

    std::fs::remove_file(tools.dir().join("usage")).unwrap();
    tools.configures("[tools]\nnode = '22'\n", &[]);
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// The stand-ins lead to a link named `mise`, and it to a file with another name.
#[test]
fn a_mise_whose_file_has_another_name_counts_like_any_other() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let file = tools.downloaded();
    let changed = |what: &str| {
        let report = runs(&project, &tools, "fresh");
        let again = runs(&project, &tools, "reused");
        assert_eq!(tools.count("mise", "config ls --json"), 1, "{what}");
        (report, again)
    };
    tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    changed("the first run");
    tools.sets("{\"FLAVOUR\": \"two\"}");
    changed("a variable");

    for command in ["/opt/one", "/opt/two"] {
        tools.wraps(TOOL, command);
        let (_, again) = changed("a wrapper");
        let said = again["diagnostics"].to_string();
        assert!(said.contains("FG4027"), "{said}");
    }

    let newer = std::fs::read_to_string(&file).unwrap() + "# a newer release\n";
    write_script(&file, &newer);
    changed("the program of mise");
}

/// The command ran with the old value or with the new one, and nobody knows with which.
#[test]
fn a_variable_that_changes_during_the_run_stores_no_pass() {
    if guard_off() {
        return;
    }
    let tools = Tools::new();
    let sets = tools.dir().join("sets").display().to_string();
    let project = Project::command(&format!(
        "[target.t]\nrunner = 'command'\ncommand = ['sh', '-c', 'cp \"$SETS.after\" \"$SETS\"']\n\
         env = {{ SETS = '{sets}' }}\n"
    ));
    tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    tools.write("sets.after", "{\"FLAVOUR\": \"two\"}");
    let report = runs(&project, &tools, "fresh");
    let why = why(&report);
    let says = "the variables that mise sets changed during the command";
    assert!(why.contains(says), "{why}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// Mise sets variables for a tool by its version, such as `JAVA_HOME`, with nothing in a config file
/// that says so. No program of the target comes from that tool, so its programs stay the same.
#[test]
fn another_version_of_a_tool_counts_though_no_config_file_sets_a_variable() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let folder = |name: &str| tools.dir().join("installs/java").join(name);
    let lists = |name: &str| {
        let own = tools.dir().join("one");
        let text = format!(
            "{}\n{}\n",
            own.display(),
            folder(name).join("bin").display()
        );
        tools.write("folders", &text);
    };
    for version in ["21.0.3", "21.0.4"] {
        std::fs::create_dir_all(folder(version).join("bin")).unwrap();
    }
    tools.configures("[tools]\njava = '21.0.3'\n", &[]);
    lists("21.0.3");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    lists("21.0.4");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");

    // The folder of `java = '21'` is a link to the newest one.
    let link = |to: &str| {
        let _ = std::fs::remove_file(folder("21"));
        std::os::unix::fs::symlink(to, folder("21")).unwrap();
    };
    link("21.0.3");
    lists("21");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    link("21.0.4");
    runs(&project, &tools, "fresh");
}

/// Every version of Rust has its programs in one folder, and a variable says which one starts.
#[test]
fn another_version_of_rust_counts_though_its_folder_stays_the_same() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    tools.configures("[tools]\nrust = '1.80'\n", &[]);
    let path = tools.dir().join("mise.toml").display().to_string();
    tools.write(
        "configs",
        &format!("[{{\"path\": \"{path}\", \"tools\": [\"rust\"]}}]"),
    );
    tools.sets("{\"RUSTUP_TOOLCHAIN\": \"1.80\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    tools.sets("{\"RUSTUP_TOOLCHAIN\": \"1.81\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// It is asked for each program and for its variables in place of its folders.
#[test]
fn a_mise_that_does_not_tell_its_folders_still_says_what_it_sets() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let program = tools.dir().join("one").join(TOOL);
    tools.write(&format!("says-{TOOL}"), &format!("{}\n", program.display()));
    std::fs::remove_file(tools.dir().join("folders")).unwrap();
    tools.sets("{\"JAVA_HOME\": \"/java/21.0.3\"}");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    tools.sets("{\"JAVA_HOME\": \"/java/21.0.4\"}");
    runs(&project, &tools, "fresh");
}
