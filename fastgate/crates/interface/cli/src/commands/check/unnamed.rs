//! A hint for the CMake tests whose passes rest on the reads table alone.

/// The most programs the hint names before it counts the rest.
const SHOWN: usize = 5;

/// Names the test programs whose command and variables named no file in the project's last run,
/// when its reads table has a `[cmake]` section. Their kept passes rest on that section's entry for
/// every file they open by a name of their own, every program they start and every library they
/// load by name while they run.
pub(super) fn hint(loaded: &fastgate_workspace::config::Loaded) -> Option<String> {
    use fastgate_reuse::table::{Language, Table};
    use fastgate_store::{Area, CacheShare, Home};
    Table::load(&loaded.root).ok()??.section(Language::Cmake)?;
    let location = fastgate_store::locate().ok()?;
    if !location.path.is_dir() {
        return None;
    }
    let home = Home::open(&location).ok()?;
    let project = crate::runview::project_id(loaded).ok()?;
    let cache = home.path(Area::Cache).join(project.folder_name());
    let names = fastgate_lang_cmake::unnamed::read(&cache.join(CacheShare::Cmake.name()));
    (!names.is_empty()).then(|| text(&names))
}

fn text(names: &[String]) -> String {
    let mut shown = names
        .iter()
        .take(SHOWN)
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>();
    if names.len() > SHOWN {
        shown.push(format!("{} more", names.len() - SHOWN));
    }
    format!(
        "the command and variables of the CMake test program(s) {} name no file, so a pass they \
         keep rests on their `[cmake]` entry in .fastgate/reads.toml: list there each file they \
         open outside their working folder, each program they start and each library they load \
         by name",
        shown.join(", ")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_hint_names_a_few_programs_and_counts_the_rest() {
        let names: Vec<String> = (1..=7).map(|n| format!("test_{n}")).collect();
        let text = super::text(&names);
        assert!(text.contains("`test_5`, 2 more"), "{text}");
        assert!(!text.contains("test_6"), "{text}");
    }
}
