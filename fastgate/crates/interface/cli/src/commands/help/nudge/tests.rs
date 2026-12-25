use super::*;

/// A home, a project below it, and the folder help runs in, all in one temporary folder.
struct World {
    root: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(root.path().join("home/work/app/src")).expect("folders");
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn places(&self) -> Places {
        Places {
            home: Some(self.path("home")),
            cwd: Some(self.path("home/work/app/src")),
            ..Places::default()
        }
    }

    /// Writes `text` at `name`, and the folders above it.
    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, text).expect("file");
    }

    fn skill(&self, folder: &str) {
        self.write(
            &format!("{folder}/fastgate/SKILL.md"),
            "---\nname: fastgate\n---\n",
        );
    }

    fn record(&self, json: &str) {
        self.write("home/.claude/plugins/installed_plugins.json", json);
    }

    fn state(&self, agent: &str) -> Found {
        nudge(agent, &self.places()).state
    }
}

#[test]
fn a_person_ci_a_script_and_an_unsettled_starter_get_no_line() {
    let world = World::new();
    for starter in [
        Starter::Person,
        Starter::Ci,
        Starter::Script,
        Starter::Unknown,
    ] {
        assert!(
            for_starter(&starter, &world.places()).is_none(),
            "{starter:?}"
        );
    }
    let agent = Starter::Agent {
        name: "Claude Code".into(),
        session: None,
    };
    assert!(for_starter(&agent, &world.places()).is_some());
}

#[test]
fn claude_code_without_the_skill_gets_its_install_command() {
    let world = World::new();
    world.skill("home/work/app/.agents/skills");
    let got = nudge("Claude Code", &world.places());
    assert_eq!(got.state, Found::Missing);
    assert!(
        got.line
            .contains("/plugin install fastgate@sids-plugin-marketplace")
    );
    assert!(
        got.line
            .starts_with("Claude Code lacks the fastgate skill.")
    );
}

#[test]
fn claude_code_finds_its_user_and_project_skill_folders() {
    for folder in [
        "home/.claude/skills",
        "home/work/app/.claude/skills",
        "home/work/app/src/.claude/skills",
    ] {
        let world = World::new();
        world.skill(folder);
        let got = nudge("Claude Code", &world.places());
        assert_eq!(got.state, Found::Installed, "{folder}");
        assert!(
            got.line
                .contains("load it before you edit a file in .fastgate/")
        );
    }
}

#[test]
fn a_folder_with_no_skill_file_is_no_skill() {
    let world = World::new();
    std::fs::create_dir_all(world.path("home/.claude/skills/fastgate")).expect("folder");
    world.write("home/.claude/skills/fastgate-other/SKILL.md", "x");
    assert_eq!(world.state("Claude Code"), Found::Missing);
}

#[test]
fn claude_config_dir_replaces_the_home_folder() {
    let world = World::new();
    world.skill("home/.claude/skills");
    let mut places = world.places();
    places.claude = Some(world.path("elsewhere"));
    assert_eq!(nudge("Claude Code", &places).state, Found::Missing);
    world.skill("elsewhere/skills");
    assert_eq!(nudge("Claude Code", &places).state, Found::Installed);
}

#[test]
fn a_user_plugin_from_any_marketplace_counts() {
    let world = World::new();
    world.record(r#"{"version":2,"plugins":{"fastgate@fastgate":[{"scope":"user"}]}}"#);
    assert_eq!(world.state("Claude Code"), Found::Installed);
}

#[test]
fn a_project_plugin_counts_only_at_or_above_the_folder_help_runs_in() {
    let world = World::new();
    let record = |project: &PathBuf| {
        let project = serde_json::to_string(project).expect("a path");
        format!(
            r#"{{"version":2,"plugins":{{"fastgate@sids-plugin-marketplace":[
                {{"scope":"project","projectPath":{project}}}]}}}}"#
        )
    };
    world.record(&record(&world.path("home/other")));
    assert_eq!(world.state("Claude Code"), Found::Missing);
    world.record(&record(&world.path("home/work/app")));
    assert_eq!(world.state("Claude Code"), Found::Installed);
}

#[test]
fn another_plugin_with_a_longer_name_is_not_fastgate() {
    let world = World::new();
    world.record(r#"{"version":2,"plugins":{"fastgate-extra@m":[{"scope":"user"}]}}"#);
    assert_eq!(world.state("Claude Code"), Found::Missing);
}

#[test]
fn a_record_in_an_unknown_shape_gives_the_line_for_both_cases() {
    let world = World::new();
    world.record(r#"{"version":1,"plugins":{"fastgate@m":{"scope":"user"}}}"#);
    let got = nudge("Claude Code", &world.places());
    assert_eq!(got.state, Found::Unknown);
    assert!(got.line.contains(NPX), "{}", got.line);
    assert!(got.line.contains(LOAD), "{}", got.line);
}

#[test]
fn a_record_that_is_a_folder_is_unknown() {
    let world = World::new();
    std::fs::create_dir_all(world.path("home/.claude/plugins/installed_plugins.json"))
        .expect("folder");
    assert_eq!(world.state("Claude Code"), Found::Unknown);
}

#[test]
fn codex_without_the_skill_gets_its_install_command() {
    let world = World::new();
    world.skill("home/.claude/skills");
    let got = nudge("Codex", &world.places());
    assert_eq!(got.state, Found::Missing);
    assert!(
        got.line
            .contains("codex plugin add fastgate@sids-plugin-marketplace")
    );
}

#[test]
fn codex_finds_its_skill_and_plugin_folders() {
    for folder in [
        "home/.codex/skills",
        "home/.agents/skills",
        "home/work/.agents/skills",
        "home/.codex/plugins/cache/any-market/fastgate/0.1.2/skills",
    ] {
        let world = World::new();
        world.skill(folder);
        assert_eq!(world.state("Codex"), Found::Installed, "{folder}");
    }
}

#[test]
fn codex_home_replaces_the_home_folder_for_its_own_folders() {
    let world = World::new();
    world.skill("home/.codex/skills");
    let mut places = world.places();
    places.codex = Some(world.path("codex-home"));
    assert_eq!(nudge("Codex", &places).state, Found::Missing);
    world.skill("codex-home/plugins/cache/m/fastgate/1/skills");
    assert_eq!(nudge("Codex", &places).state, Found::Installed);
}

#[test]
fn another_codex_plugin_is_not_fastgate() {
    let world = World::new();
    world.skill("home/.codex/plugins/cache/m/other/1/skills");
    world.write(
        "home/.codex/plugins/cache/m/fastgate",
        "a file, not a folder",
    );
    assert_eq!(world.state("Codex"), Found::Missing);
}

#[test]
fn an_agent_whose_folders_are_unknown_gets_the_line_for_both_cases() {
    let world = World::new();
    world.skill("home/.claude/skills");
    let got = nudge("Cursor", &world.places());
    assert_eq!(got.state, Found::Unknown);
    assert!(got.line.starts_with("If Cursor lacks the fastgate skill"));
    assert!(got.line.contains(NPX), "{}", got.line);
}

#[test]
fn without_a_home_nothing_is_claimed() {
    let places = Places::default();
    assert_eq!(nudge("Claude Code", &places).state, Found::Unknown);
    assert_eq!(nudge("Codex", &places).state, Found::Unknown);
}

#[test]
fn every_line_is_one_line_and_ends_the_help() {
    let world = World::new();
    for agent in ["Claude Code", "Codex", "Cursor"] {
        let got = nudge(agent, &world.places());
        assert!(!got.line.contains('\n'), "{}", got.line);
        let help = append("Usage: fastgate\n".into(), Some(&got));
        assert_eq!(help, format!("Usage: fastgate\n\n{}\n", got.line));
    }
    assert_eq!(
        append("Usage: fastgate\n".into(), None),
        "Usage: fastgate\n"
    );
}

#[test]
fn the_document_names_the_agent_and_the_state() {
    let world = World::new();
    let doc = serde_json::to_value(nudge("Codex", &world.places())).expect("JSON");
    assert_eq!(doc["agent"], "Codex");
    assert_eq!(doc["state"], "missing");
    assert!(
        doc["line"]
            .as_str()
            .is_some_and(|l| l.starts_with("Codex lacks"))
    );
}

#[test]
fn the_project_walk_stops_at_the_repository_top() {
    let world = World::new();
    world.skill("home/work/.claude/skills");
    assert_eq!(world.state("Claude Code"), Found::Installed);
    std::fs::create_dir_all(world.path("home/work/app/.git")).expect("a repository");
    assert_eq!(world.state("Claude Code"), Found::Missing);
}
