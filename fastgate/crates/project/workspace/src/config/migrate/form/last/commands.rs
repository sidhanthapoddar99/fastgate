//! `checks.wrap` stands in front of every command now, also of a recipe and a service. So it is
//! taken out where an old step had written it itself.

use crate::config::form::yaml::{Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::tree::source::Source;
use fastgate_base::config_files::PROJECT;

pub(super) fn unwrap(draft: &mut Draft<'_>) {
    let Some(wrap) = project_wrap(draft) else {
        return;
    };
    let mut without = Vec::new();
    let places = [".fastgate/recipes/", ".fastgate/resources/"];
    for (path, page) in &mut draft.pages {
        if places.iter().any(|folder| path.starts_with(folder))
            && let Yaml::Map(body) = &mut page.body
            && !map(body, &wrap)
        {
            without.push(format!("`{path}`"));
        }
    }
    if !without.is_empty() {
        let text = format!(
            "`checks.wrap` stands in front of the commands of recipes and services too now. These \
             ran without it: {}",
            without.join(", ")
        );
        draft.note(NoteKind::Changed, &Source::Default, text);
    }
}

fn project_wrap(draft: &Draft<'_>) -> Option<Vec<String>> {
    let Yaml::Map(project) = &draft.pages.get(PROJECT)?.body else {
        return None;
    };
    let Some(Yaml::Map(checks)) = project.get("checks") else {
        return None;
    };
    match checks.get("wrap")? {
        Yaml::Words(words) => Some(words.clone()),
        _ => None,
    }
}

/// Takes `wrap` out of every command below. Gives back whether each one had it.
fn map(map: &mut Map, wrap: &[String]) -> bool {
    let mut all = true;
    for field in &mut map.fields {
        all &= match (field.key.as_str(), &mut field.value) {
            ("run" | "ready" | "cleanup", value) => command(value, wrap),
            ("env" | "args" | "request", _) => true,
            (_, Yaml::Map(inner)) => self::map(inner, wrap),
            _ => true,
        };
    }
    all
}

/// One command, or a list of them.
fn command(value: &mut Yaml, wrap: &[String]) -> bool {
    match value {
        Yaml::Words(words) if words.starts_with(wrap) => {
            words.drain(..wrap.len());
            true
        }
        Yaml::List(items) => {
            let mut all = true;
            for item in items {
                all &= command(&mut item.value, wrap);
            }
            all
        }
        Yaml::Map(inner) => map(inner, wrap),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projects_wrap_stands_once() {
        let words = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        let mut block = Map::open();
        block.put("run", Yaml::Words(words(&["mise", "exec", "--", "make"])));
        assert!(map(&mut block, &words(&["mise", "exec", "--"])));
        assert!(
            block
                .get("run")
                .is_some_and(|run| run.same(&Yaml::Words(words(&["make"]))))
        );
        assert!(
            !map(&mut block, &words(&["mise", "exec", "--"])),
            "it ran without the wrap"
        );
    }
}
