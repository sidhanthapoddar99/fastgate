//! A command of the project's own.

use super::Leaf;
use crate::config::form::yaml::Yaml;
use crate::config::keys::target::Rung;
use crate::config::migrate::form::braces;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::plan::Member;
use crate::config::migrate::form::plan::cover::folder;

pub(super) fn write(draft: &mut Draft<'_>, member: &Member<'_>, leaf: &mut Leaf) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    let kind = match def.rung {
        Rung::Lint => "lint",
        Rung::Format => "format",
        Rung::Typecheck => "typecheck",
        Rung::Test => "test",
        Rung::Check => "check",
    };
    draft.put(&mut leaf.map, "type", kind, &at("rung"));
    if let Some(each) = &def.per_file {
        let run = Yaml::Words(braces::words(&each.value.command.value));
        draft.put(&mut leaf.map, "run", run, &at("per-file"));
        leaf.map.put("each", each.value.files.value.clone());
    } else if let Some(command) = &def.command {
        let run = Yaml::Words(braces::words(&command.value));
        draft.put(&mut leaf.map, "run", run, &at("command"));
    }
    if def.junit.as_ref().is_some_and(|junit| junit.value) {
        draft.put(&mut leaf.map, "report", "junit", &at("junit"));
    }
    if let Some(cwd) = def
        .cwd
        .as_ref()
        .filter(|cwd| !folder(&cwd.value).is_empty())
    {
        draft.put(&mut leaf.map, "root", folder(&cwd.value), &at("cwd"));
    }
    // Without `reads` a command runs every time. The old one was kept as long as no file of its
    // boundary changed, and an empty list says just that.
    let every_time = matches!(leaf.values.get("reuse"), Some(Yaml::Bool(false)));
    if leaf.map.get("reads").is_none() && !every_time {
        leaf.map.put("reads", Yaml::List(Vec::new()));
    }
}
