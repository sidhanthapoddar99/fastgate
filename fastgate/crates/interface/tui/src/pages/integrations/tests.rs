//! The page as a person meets it: each agent's commands, and the one to copy.

use crate::app::Effect;
use crate::testing::{Stage, story};

/// Integrations, opened from the menu: three past Project.
fn opened() -> Stage {
    let mut stage = Stage::new(story());
    stage.press("@Global esc down down down down enter");
    stage
}

fn copied(stage: &Stage) -> Vec<&str> {
    let copies = stage.did.iter().filter_map(|e| match e {
        Effect::Copy(text) => Some(text.as_str()),
        _ => None,
    });
    copies.collect()
}

#[test]
fn each_agent_shows_its_commands_and_any_agent_the_guide() {
    let stage = opened();
    let screen = stage.screen(120, 40);
    for said in [
        "Integrations",
        "Claude Code",
        "Add the plugin's marketplace",
        "/plugin marketplace add example/marketplace",
        "Teach any agent now",
        "fastgate --skill",
    ] {
        assert!(screen.contains(said), "{said}\n{screen}");
    }
}

#[test]
fn c_and_enter_copy_the_selected_command() {
    let mut stage = opened();
    stage.press("c");
    assert_eq!(
        copied(&stage).last(),
        Some(&"/plugin marketplace add example/marketplace")
    );
    stage.press("down enter");
    assert_eq!(copied(&stage).last(), Some(&"fastgate --skill"));
}
