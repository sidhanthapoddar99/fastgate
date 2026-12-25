//! What a person keeps for one checkout: `fastgate.local.toml`, `.fastgate/local/*.toml` and an
//! uncommitted `fastgate.extra.json`. The project is converted a second time with these files, and
//! what comes out differently goes to the same file below `.fastgate/local/`.

use super::draft::{Draft, Page};
use super::note::{Note, NoteKind};
use super::old::Old;
use super::{NewForm, convert, finished};
use crate::config::form::yaml::{Comment, Field, Map, Yaml, document};
use crate::config::load::{EXTRA_FILE, LOCAL_FILE};
use crate::git::{run_git, would_ignore};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const LOCAL: &str = ".fastgate/local";
const IGNORE: &str = ".fastgate/.gitignore";

/// Adds the person's own files to `form`, whose files hold `shared`.
pub(super) fn add(form: &mut NewForm, shared: &BTreeMap<String, Page>, root: &Path, version: &str) {
    let files = own_files(root);
    let inside = files.iter().filter_map(|file| file.strip_prefix(root).ok());
    form.own = inside.map(Path::to_owned).collect();
    if form.own.is_empty() {
        return;
    }
    let Ok(old) = Old::whole(root) else {
        for file in &form.own {
            let text = "this file of yours does not load, so nothing of it is carried over. Write \
                        what you need of it below `.fastgate/local/`";
            form.notes.push(note(file, text.to_owned()));
        }
        return;
    };
    let mut draft = Draft::new(&old);
    convert(&mut draft, version);
    let (pages, more) = local(shared, &draft);
    let whole = finished(draft);
    let mine = |note: &Note| {
        note.file
            .as_ref()
            .is_some_and(|file| form.own.contains(file))
    };
    let notes: Vec<Note> = whole.notes.into_iter().filter(mine).collect();
    form.notes.extend(notes);
    let first = form.own[0].clone();
    form.notes
        .extend(more.into_iter().map(|text| note(&first, text)));
    for (path, text) in whole.files {
        let plain = !shared.contains_key(&*path.to_string_lossy()) && !pages.contains_key(&path);
        if plain && form.files.get(&path) != Some(&text) {
            let text = format!(
                "your own file changes `{}`, which has no place of its own",
                path.display()
            );
            form.notes.push(note(&first, text));
        }
    }
    // The comparison runs with these files too, because fastgate reads them.
    form.names = whole.names;
    form.before = whole.before;
    if pages.is_empty() {
        return;
    }
    form.files.extend(pages.into_values());
    keep_out(form, root, &first);
}

/// The new local files by the file that they change, and what they can't say.
fn local(
    shared: &BTreeMap<String, Page>,
    draft: &Draft<'_>,
) -> (BTreeMap<PathBuf, (PathBuf, String)>, Vec<String>) {
    let mut files = BTreeMap::new();
    let mut more = Vec::new();
    let none = Page {
        header: Vec::new(),
        body: Yaml::Map(Map::open()),
    };
    for (path, page) in &draft.pages {
        let base = shared.get(path).unwrap_or(&none);
        let mut gone = Vec::new();
        let body = differing(&base.body, &page.body, "", &mut gone);
        for key in gone {
            more.push(format!(
                "your own file takes `{key}` out of `{path}`, which a local file can't do"
            ));
        }
        let Some(body) = body else {
            continue;
        };
        let header = if page.header == base.header {
            &[][..]
        } else {
            &page.header
        };
        let name = path.strip_prefix(".fastgate/").unwrap_or(path);
        let file = PathBuf::from(format!("{LOCAL}/{name}"));
        files.insert(PathBuf::from(path), (file, document(header, &body)));
    }
    (files, more)
}

/// What `new` sets differently from `base`. Settings merge by their names, and a list counts as a
/// whole. `gone` gets the settings that only `base` has.
fn differing(base: &Yaml, new: &Yaml, at: &str, gone: &mut Vec<String>) -> Option<Yaml> {
    let (Yaml::Map(old), Yaml::Map(map)) = (base, new) else {
        return (bare(base) != bare(new)).then(|| new.clone());
    };
    let mut more = Map {
        fields: Vec::new(),
        shape: map.shape,
    };
    let full = |key: &str| {
        if at.is_empty() {
            key.to_owned()
        } else {
            format!("{at}.{key}")
        }
    };
    for field in &map.fields {
        let before = old.fields.iter().find(|other| other.key == field.key);
        let value = match before {
            Some(before) => differing(&before.value, &field.value, &full(&field.key), gone),
            None => Some(field.value.clone()),
        };
        let own = before.is_none_or(|before| before.comment != field.comment);
        more.fields.extend(value.map(|value| Field {
            key: field.key.clone(),
            value,
            comment: if own {
                field.comment.clone()
            } else {
                Comment::default()
            },
        }));
    }
    let lost = old
        .fields
        .iter()
        .filter(|field| map.get(&field.key).is_none());
    gone.extend(lost.map(|field| full(&field.key)));
    (!more.fields.is_empty()).then_some(Yaml::Map(more))
}

/// The value alone, without a comment and without how it is laid out.
fn bare(value: &Yaml) -> Yaml {
    match value {
        Yaml::List(items) => {
            Yaml::List(items.iter().map(|item| bare(&item.value).into()).collect())
        }
        Yaml::Map(map) => {
            let mut plain = Map::default();
            for field in &map.fields {
                plain.put(&field.key, bare(&field.value));
            }
            Yaml::Map(plain)
        }
        other => other.clone(),
    }
}

/// These files hold for one checkout, so Git leaves them out.
fn keep_out(form: &mut NewForm, root: &Path, first: &Path) {
    if would_ignore(root, Path::new(LOCAL)) {
        return;
    }
    if root.join(IGNORE).exists() {
        let text = format!("write `local/` into `{IGNORE}`, or Git takes your own files along");
        form.notes.push(note(first, text));
        return;
    }
    form.files.insert(IGNORE.into(), "local/\n".to_owned());
}

fn note(file: &Path, text: String) -> Note {
    Note {
        kind: NoteKind::ByHand,
        file: Some(file.to_owned()),
        line: None,
        old: String::new(),
        text,
    }
}

/// The files that a person keeps for themselves, with nothing in them.
pub(super) fn blank(root: &Path) -> Vec<(PathBuf, String)> {
    own_files(root)
        .into_iter()
        .map(|file| {
            let json = file.extension().is_some_and(|e| e == "json");
            (file, if json { "{}" } else { "" }.to_owned())
        })
        .collect()
}

/// The files that hold only for this checkout, as far as they are there. `fastgate.extra.json` is
/// one of them while Git does not track it.
pub(super) fn own_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join(LOCAL_FILE)];
    let extra = run_git(
        root,
        &["ls-files", "--error-unmatch", "--", EXTRA_FILE],
        &[1],
    );
    if !extra.is_ok_and(|ran| ran.code == Some(0)) {
        files.push(root.join(EXTRA_FILE));
    }
    if let Ok(folder) = std::fs::read_dir(root.join(".fastgate/local")) {
        let inside = folder.filter_map(|entry| Some(entry.ok()?.path()));
        files.extend(inside.filter(|path| path.extension().is_some_and(|e| e == "toml")));
    }
    files.retain(|file| file.is_file());
    files.sort();
    files
}
