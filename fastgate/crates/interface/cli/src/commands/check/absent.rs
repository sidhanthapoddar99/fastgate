//! A hint for each lint, format check or type check that a boundary doesn't have although nobody
//! wrote so.

use fastgate_lint::inputs::configs::shown;
use fastgate_workspace::config::{Absent, Lack, Loaded};
use fastgate_workspace::select::Rung;

pub(super) fn hints(loaded: &Loaded) -> impl Iterator<Item = String> {
    let absent = loaded.absent().iter();
    absent.map(|absent| {
        let file = absent.file.as_ref().map(|file| shown(&loaded.root, file));
        text(absent, file.as_deref())
    })
}

fn text(absent: &Absent, file: Option<&str>) -> String {
    let (word, called) = match absent.rung {
        Rung::Format => ("format", "format check"),
        Rung::Typecheck => ("typecheck", "type check"),
        _ => ("lint", "lint"),
    };
    let own = "run your own tool with `custom`";
    let (why, way) = match &absent.why {
        Lack::Tool(tools) => {
            let one = if tools.len() == 1 { "it" } else { "one" };
            let why = format!("the project has no {}", tools.join(" or "));
            (why, format!("Add {one}, {own}"))
        }
        Lack::Language(language) => {
            let why = format!("fastgate has none for {language} yet");
            (why, "Run your own tool with `custom`".to_owned())
        }
        Lack::Project(name) => (format!("no {name} here or above"), format!("Add it, {own}")),
        Lack::Package => {
            let why = "no Cargo package has its code".to_owned();
            (why, "Add the package's `Cargo.toml` to `paths`".to_owned())
        }
    };
    let place = file.map_or_else(String::new, |file| format!(" in `{file}`"));
    format!(
        "`{}` has no {called}: {why}. {way}, or write `{word}: false`{place}",
        absent.boundary
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_names_the_tool_and_the_word_that_says_it_is_on_purpose() {
        let said = |rung, why| {
            let boundary = "web".to_owned();
            let absent = Absent {
                boundary,
                rung,
                why,
                file: None,
            };
            text(&absent, Some(".fastgate/boundaries/web.yaml"))
        };
        assert_eq!(
            said(Rung::Lint, Lack::Tool(vec!["oxlint"])),
            "`web` has no lint: the project has no oxlint. Add it, run your own tool with \
             `custom`, or write `lint: false` in `.fastgate/boundaries/web.yaml`"
        );
        assert_eq!(
            said(Rung::Typecheck, Lack::Tool(vec!["mypy", "ty"])),
            "`web` has no type check: the project has no mypy or ty. Add one, run your own tool \
             with `custom`, or write `typecheck: false` in `.fastgate/boundaries/web.yaml`"
        );
        assert_eq!(
            said(Rung::Lint, Lack::Language("Go")),
            "`web` has no lint: fastgate has none for Go yet. Run your own tool with `custom`, or \
             write `lint: false` in `.fastgate/boundaries/web.yaml`"
        );
    }
}
