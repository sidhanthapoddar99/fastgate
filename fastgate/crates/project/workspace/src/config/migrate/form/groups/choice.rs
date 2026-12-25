//! What the file of a language can say for all of its groups of tests, such as `build-type`. A
//! group writes it again only when it differs.

use super::Leaf;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::Yaml;
use crate::config::keys::target::Runner;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::languages::{Languages, most};
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::Plan;
use crate::config::migrate::form::plan::role::{language, tool};

/// One setting that a language's file takes.
struct Choice {
    runner: Runner,
    key: &'static str,
    /// The value when nobody writes it. `None`: there is no word for it.
    normal: Option<Yaml>,
    /// Whether a group can write it too.
    group: bool,
}

fn choices() -> Vec<Choice> {
    let choice = |runner, key, normal: Option<Yaml>, group| Choice {
        runner,
        key,
        normal,
        group,
    };
    vec![
        choice(Runner::Rust, "build-type", Some("dev".into()), true),
        choice(Runner::Rust, "target-dir", None, true),
        choice(Runner::Vitest, "runtime", Some("node".into()), true),
        choice(Runner::Bun, "bunfig", None, true),
        choice(Runner::Bun, "isolate", Some(true.into()), true),
        choice(Runner::Pytest, "split", Some(true.into()), true),
        choice(Runner::Go, "trimpath", Some(true.into()), false),
        choice(Runner::Cmake, "preset", None, false),
        choice(Runner::Cmake, "configure", None, false),
        choice(Runner::Cmake, "build-type", None, true),
        choice(Runner::Cmake, "share-compiles", Some(true.into()), false),
        choice(Runner::Dotnet, "build-type", None, true),
    ]
}

pub(super) fn write(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    leaves: &mut [Leaf],
    languages: &mut Languages,
) {
    for choice in choices() {
        one(draft, leaves, languages, &choice);
    }
    tools(draft, plan, leaves, languages);
}

fn runner(draft: &Draft<'_>, leaf: &Leaf) -> Runner {
    draft.old.project.target[&leaf.old].value.runner
}

fn one(draft: &mut Draft<'_>, leaves: &mut [Leaf], languages: &mut Languages, choice: &Choice) {
    let mut mine: Vec<&mut Leaf> = leaves
        .iter_mut()
        .filter(|leaf| runner(draft, leaf) == choice.runner)
        .collect();
    let own = |leaf: &&mut Leaf| {
        leaf.choices
            .get(choice.key)
            .cloned()
            .or_else(|| choice.normal.clone())
    };
    let values: Vec<Option<Yaml>> = mine.iter().map(own).collect();
    let set: Vec<Yaml> = values.iter().flatten().cloned().collect();
    let Some(first) = set.first().cloned() else {
        return;
    };
    let everyone = set.len() == values.len() && set.iter().all(|value| value.same(&first));
    let wide = if everyone {
        Some(first.clone())
    } else if choice.normal.is_some() {
        most(&set).or_else(|| choice.normal.clone())
    } else {
        // Without a word for "none", a wide value would reach the groups that have none.
        (!choice.group).then(|| most(&set).unwrap_or(first))
    };
    let is_normal = |value: &Yaml| {
        choice
            .normal
            .as_ref()
            .is_some_and(|normal| normal.same(value))
    };
    if let (Some(wide), Some(language)) = (&wide, language(choice.runner))
        && !is_normal(wide)
    {
        merge(languages, language, choice.key, wide.clone());
    }
    for (leaf, value) in mine.iter_mut().zip(values) {
        let same = match (&value, &wide) {
            (Some(value), Some(wide)) => value.same(wide),
            (None, None) => true,
            _ => false,
        };
        let path = ["target", &leaf.old, old_key(choice.key)];
        match value {
            _ if same => {}
            Some(value) if choice.group => draft.put(&mut leaf.map, choice.key, value, &path),
            _ => {
                let text = format!(
                    "one project has one `{}` for the language, and `{}` had another one than \
                     the most",
                    choice.key, leaf.old
                );
                draft.note_at(NoteKind::ByHand, &path, text);
            }
        }
    }
}

/// `configure` may hold what a configure reads already.
fn merge(languages: &mut Languages, language: Language, key: &str, value: Yaml) {
    let file = languages.of(language);
    match (file.map_mut(key), value) {
        (Some(there), Yaml::Map(more)) => {
            for field in more.fields {
                there.put_with(&field.key, field.value, field.comment);
            }
            there.sort(&["flags"]);
        }
        (_, value) => file.put(key, value),
    }
}

fn old_key(key: &str) -> &str {
    match key {
        "build-type" => "profile",
        key => key,
    }
}

/// `tool` for a group whose tests another tool of the language runs than most.
fn tools(draft: &Draft<'_>, plan: &Plan<'_>, leaves: &mut [Leaf], languages: &mut Languages) {
    for leaf in leaves.iter_mut().filter(|leaf| !leaf.custom) {
        let runner = runner(draft, leaf);
        if !matches!(runner, Runner::Vitest | Runner::Jest | Runner::Bun) {
            continue;
        }
        let wide = match languages.of(Language::TypeScript).get("tools") {
            Some(Yaml::Map(tools)) => tools.get("test").map(Yaml::plain),
            _ => None,
        };
        let wide = wide.unwrap_or_default();
        let name = wide
            .get("name")
            .or(Some(&wide))
            .and_then(|name| name.as_str());
        let name = name.map(|name| name.split('@').next().unwrap_or(name));
        if name != Some(tool(runner, None)) && plan.boundaries[leaf.at].language.is_some() {
            leaf.map.put("tool", tool(runner, None));
        }
    }
}
