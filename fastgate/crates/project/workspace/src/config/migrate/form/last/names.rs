//! The old config files have new names. A boundary that held them, a check that read them and a
//! comment that speaks of them name the new ones.

use crate::config::form::yaml::{Comment, Item, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::tree::source::Source;
use fastgate_base::config_files::{OLD_MAIN, PROJECT};

/// The settings that name files of the project.
const FILES: [&str; 5] = ["paths", "reads", "looks", "files", "except"];

pub(super) fn write(draft: &mut Draft<'_>) {
    let mut told = Vec::new();
    for (path, page) in &mut draft.pages {
        for line in &mut page.header {
            *line = today(line);
        }
        if let Yaml::Map(body) = &mut page.body
            && map(body)
        {
            told.push(format!("`{path}`"));
        }
    }
    if !told.is_empty() {
        let text = format!(
            "{} named old config files, and the new ones stand there now. A test that opens an old \
             one has to read the new one",
            told.join(", ")
        );
        draft.note(NoteKind::Changed, &Source::Default, text);
    }
}

/// Gives back whether a setting below named an old file.
fn map(map: &mut Map) -> bool {
    let mut any = false;
    for field in &mut map.fields {
        comment(&mut field.comment);
        let files = FILES.contains(&field.key.as_str());
        any |= match &mut field.value {
            Yaml::Map(inner) => self::map(inner),
            Yaml::List(items) => items
                .iter_mut()
                .fold(false, |any, one| any | item(one, files)),
            _ => false,
        };
    }
    any
}

fn item(item: &mut Item, files: bool) -> bool {
    comment(&mut item.comment);
    match &mut item.value {
        Yaml::Map(inner) => map(inner),
        Yaml::Text(text) if files => {
            let new = today(text);
            let differs = new != *text;
            *text = new;
            differs
        }
        _ => false,
    }
}

fn comment(comment: &mut Comment) {
    for line in comment.above.iter_mut().chain(&mut comment.beside) {
        *line = today(line);
    }
}

/// `text` with the names that the config files have today.
fn today(text: &str) -> String {
    let ends = |letter: char| letter.is_whitespace() || "`'\"();".contains(letter);
    let words = text.split_inclusive(ends).map(|word| {
        let name = word
            .trim_end_matches(ends)
            .trim_end_matches(['.', ',', ':']);
        if name.trim_start_matches('!') == OLD_MAIN {
            word.replacen(OLD_MAIN, PROJECT, 1)
        } else if name.contains(".fastgate/boundaries/") && name.ends_with(".toml") {
            word.replacen(".toml", ".yaml", 1)
        } else {
            word.to_owned()
        }
    });
    words.collect()
}

#[cfg(test)]
mod tests {
    use super::today;

    #[test]
    fn only_the_projects_own_config_files_get_new_names() {
        let cases = [
            ("!fastgate.toml", "!.fastgate/fastgate.yaml"),
            (
                "see `fastgate.toml`, and go on",
                "see `.fastgate/fastgate.yaml`, and go on",
            ),
            (
                ".fastgate/boundaries/{a,b}.toml",
                ".fastgate/boundaries/{a,b}.yaml",
            ),
            ("sub/fastgate.toml", "sub/fastgate.toml"),
            (
                "Cargo.toml in .fastgate/boundaries/a.toml.",
                "Cargo.toml in .fastgate/boundaries/a.yaml.",
            ),
        ];
        for (old, new) in cases {
            assert_eq!(today(old), new);
        }
    }
}
