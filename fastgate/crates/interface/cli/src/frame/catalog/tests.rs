use super::*;

#[test]
fn a_default_marker_becomes_a_field() {
    let (help, default) =
        lift_default("The project file [default: the first .fastgate/fastgate.yaml]");
    assert_eq!(help, "The project file");
    assert_eq!(
        default.as_deref(),
        Some("the first .fastgate/fastgate.yaml")
    );
    assert_eq!(lift_default("Plain"), ("Plain".to_owned(), None));
}

fn example_uses(example: &Example, flag: &Flag) -> bool {
    example.run.split_whitespace().any(|word| {
        let spelling = word.split('=').next().unwrap_or(word);
        flag.long.as_deref() == Some(spelling) || flag.short.as_deref() == Some(spelling)
    })
}

#[test]
fn the_catalog_documents_each_command_and_flag() {
    let catalog = catalog(&tree::tree());
    for command in &catalog.commands {
        let Entry {
            path,
            summary,
            examples,
            ..
        } = command;
        assert!(!summary.is_empty(), "`{path}` has no summary");
        assert!(
            (2..=3).contains(&examples.len()),
            "`{path}` must have two or three examples"
        );
        let prefix = format!("fastgate {path}");
        for example in examples {
            assert!(
                example.run == prefix
                    || example
                        .run
                        .strip_prefix(&prefix)
                        .is_some_and(|rest| rest.starts_with(' ')),
                "`{path}` has an example for another command: {}",
                example.run,
            );
            assert!(
                !example
                    .run
                    .contains(['|', '>', '<', '\'', '"', '$', ';', '&']),
                "{}",
                example.run
            );
            assert!(!example.does.is_empty(), "`{}` says nothing", example.run);
        }
        assert_documented_flags(command, &catalog.global_flags);
    }
    for flag in &catalog.global_flags {
        assert!(
            catalog
                .commands
                .iter()
                .flat_map(|entry| entry.examples.iter().chain(&entry.failing))
                .any(|example| example_uses(example, flag)),
            "no example uses the global flag `{}`",
            flag.name,
        );
    }
}

fn assert_documented_flags(command: &Entry, global_flags: &[Flag]) {
    let Entry {
        path,
        flags,
        arguments,
        examples,
        failing,
        ..
    } = command;
    for flag in flags.iter().chain(arguments).chain(global_flags) {
        assert!(
            !flag.help.is_empty(),
            "`{path}` has no help for {}",
            flag.name
        );
    }
    for flag in flags.iter().chain(arguments) {
        assert!(
            !flag.help.contains("[env:"),
            "`{path}` must declare {}'s environment in its spec",
            flag.name
        );
    }
    for flag in flags {
        assert!(
            examples
                .iter()
                .chain(failing)
                .any(|example| example_uses(example, flag)),
            "no example of `{path}` uses `{}`",
            flag.name,
        );
    }
}

#[test]
fn the_catalog_distinguishes_global_and_root_flags() {
    let catalog = catalog(&tree::tree());
    let json = catalog
        .global_flags
        .iter()
        .filter(|flag| flag.long.as_deref() == Some("--json"));
    assert_eq!(json.count(), 1);
    let root: Vec<_> = catalog
        .root_flags
        .iter()
        .filter_map(|flag| flag.long.as_deref())
        .collect();
    assert_eq!(root, ["--skill", "--version"]);
}

#[test]
fn environment_help_matches_each_command_path() {
    let root = tree::tree();
    let catalog = catalog(&root);
    let vars = |path: &str| {
        &catalog
            .commands
            .iter()
            .find(|entry| entry.path == path)
            .unwrap()
            .environment
    };
    let vars_for = |path| vars(path).iter().map(|var| var.name).collect::<Vec<_>>();
    assert_eq!(vars("home status")[0].name, "FASTGATE_HOME");
    assert_eq!(vars("home status")[0].default, Some("$HOME/.fastgate"));
    assert!(vars_for("config show").contains(&"FASTGATE_CONFIG"));
    assert_eq!(vars_for("config explain"), vars_for("config show"));
    assert!(vars("config schema").is_empty());
    for (path, variable) in [
        (["home", "status"], "FASTGATE_HOME"),
        (["config", "explain"], "FASTGATE_CONFIG"),
    ] {
        assert!(catalog.environment.iter().any(|var| var.name == variable));
        let page = tree::find(&root, &path)
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(page.contains(&format!("[env: {variable}]")), "{page}");
    }
}

#[test]
fn topics_do_not_hide_commands_or_name_them_outside_backticks() {
    let catalog = catalog(&tree::tree());
    let commands = catalog
        .commands
        .iter()
        .filter(|entry| !entry.path.contains(' '))
        .map(|entry| entry.path.as_str())
        .collect::<Vec<_>>();
    for topic in crate::commands::help::topics::ALL {
        assert!(
            !commands.contains(&topic.name),
            "topic `{}` hides a command",
            topic.name
        );
        let bare = bare_commands(&topic.body(), &commands);
        assert!(
            bare.is_empty(),
            "topic `{}` has bare commands: {bare:?}",
            topic.name
        );
    }
}

fn bare_commands(body: &str, commands: &[&str]) -> Vec<String> {
    let prose = body
        .lines()
        .filter(|line| !line.starts_with("  "))
        .collect::<Vec<_>>()
        .join(" ");
    let outside = prose.split('`').step_by(2).collect::<Vec<_>>().join(" ");
    let words = outside
        .split_whitespace()
        .map(|word| word.trim_end_matches(['.', ',', ';', ':']))
        .collect::<Vec<_>>();
    words
        .windows(2)
        .filter(|words| {
            words[0] == "fastgate" && (words[1].starts_with('-') || commands.contains(&words[1]))
        })
        .map(|words| words.join(" "))
        .collect()
}

#[test]
fn bare_prose_names_are_distinguished_from_examples_and_mentions() {
    let commands = ["home"];
    assert_eq!(
        bare_commands(
            "Run fastgate home status. `fastgate home` is fine.\n  fastgate home  example",
            &commands
        ),
        ["fastgate home"],
    );
    assert!(bare_commands("every fastgate process", &commands).is_empty());
}

#[test]
fn the_selection_topic_applies_reads_and_boundaries_to_one_path() {
    let topic = crate::commands::help::topics::find("selection").expect("selection topic");
    let body = topic.body();
    for expected in [
        "The `reads` of a group select it",
        "Each boundary that counts the edited path",
        "fastgate plan --explain docs/api.md",
    ] {
        assert!(body.contains(expected), "{body}");
    }
}

#[test]
fn the_start_group_names_at_most_three_commands() {
    let start = catalog(&tree::tree())
        .commands
        .into_iter()
        .filter(|entry| entry.group == Some(super::super::spec::Group::Start))
        .count();
    assert!(
        (1..=3).contains(&start),
        "the start group has {start} commands"
    );
}

#[test]
fn every_topic_prints() {
    use crate::commands::help;
    use crate::frame::emit;

    let root = tree::tree();
    for topic in help::topics::ALL {
        let printed = emit::result(
            false,
            "help",
            help::for_path(&root, &[topic.name.to_owned()]),
        );
        assert_eq!(printed.exit, 0, "help {}", topic.name);
        assert!(
            !printed.stdout.contains("{EXIT_CODES}"),
            "help {}",
            topic.name
        );
    }
}
