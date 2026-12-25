//! A folder in a list of paths means everything below it, as in a `.gitignore`: with and without a
//! `/` at its end, and also behind a `!`.
//!
//! What a check reads and writes counts below each name anyway. `paths` and `files` go to many
//! readers that take a glob by its text, so there each name gets its `/**` as an entry beside it. The
//! name stays, because it can be a file, a link or a folder of its own in Git, and because a
//! deleted folder can't be asked what it was.

use super::facts::Facts;
use super::keys::boundary::{Boundary, Switch};
use super::keys::words::{Text, Texts};
use super::typed::Form;
use crate::config::build::check::plain_glob;

const BELOW: &str = "/**";

/// Writes out each folder that a list of `form` names.
pub(super) fn open(form: &mut Form, facts: &Facts<'_>) {
    for boundary in form.boundaries.values_mut() {
        of_boundary(&mut boundary.value, facts);
    }
    for recipe in form.recipes.values_mut() {
        let recipe = &mut recipe.value;
        counted([&mut recipe.writes].into_iter().chain(&mut recipe.reads));
        for block in recipe
            .blocks
            .iter_mut()
            .flat_map(|blocks| blocks.values_mut())
        {
            let block = &mut block.value;
            counted([&mut block.writes].into_iter().chain(&mut block.reads));
        }
    }
    let configure = &mut form.languages.c.configure;
    counted([&mut configure.reads, &mut configure.looks]);
    let resources = form.resources.values_mut();
    for service in resources.flat_map(|resource| resource.value.services.values_mut()) {
        let service = &mut service.value;
        counted([&mut service.writes].into_iter().chain(&mut service.reads));
    }
}

fn of_boundary(boundary: &mut Boundary, facts: &Facts<'_>) {
    owned(&mut boundary.paths, facts);
    counted(&mut boundary.reads);
    if let Some(Switch::Table(groups)) = boundary.test.as_mut().map(|test| &mut test.value) {
        for group in groups.values_mut().map(|group| &mut group.value) {
            owned(&mut group.files, facts);
            counted([&mut group.reads, &mut group.looks, &mut group.writes]);
        }
    }
    for custom in boundary.custom.values_mut().map(|custom| &mut custom.value) {
        let lists = [&mut custom.looks, &mut custom.writes];
        counted(lists.into_iter().chain(&mut custom.reads));
    }
}

/// Lists whose readers count what lies below a name. Only a `/` at the end would say nothing to them.
fn counted<'a>(lists: impl IntoIterator<Item = &'a mut Texts>) {
    for entry in lists.into_iter().flatten() {
        if let Some(plain) = without_slash(&entry.value) {
            entry.value = plain;
        }
    }
}

/// `apps/web/` as `apps/web`, and `apps/*/`, whose text alone names files too, as `apps/*/**`.
fn without_slash(entry: &str) -> Option<String> {
    let name = entry.strip_suffix('/')?;
    let is_name = !matches!(name, "" | "!") && !name.ends_with('/');
    is_name.then(|| match !names_one(name) && !name.ends_with("**") {
        true => format!("{name}{BELOW}"),
        false => name.to_owned(),
    })
}

/// Whether the last part of a glob spells out a name, and so can be that of a folder.
fn names_one(glob: &str) -> bool {
    !last(glob).contains(['*', '?', '['])
}

fn last(glob: &str) -> &str {
    glob.rsplit('/').next().unwrap_or(glob)
}

/// A list that says which files belong to something.
fn owned(list: &mut Texts, facts: &Facts<'_>) {
    counted([&mut *list]);
    let whole = std::mem::take(list).into_iter();
    list.extend(whole.flat_map(|entry| with_below(entry, facts)));
}

fn with_below(entry: Text, facts: &Facts<'_>) -> Texts {
    let glob = entry.value.strip_prefix('!').unwrap_or(&entry.value);
    // A person hears of a bad entry once.
    if !names_one(glob) || plain_glob(glob).is_err() {
        return vec![entry];
    }
    let below = Text {
        value: format!("{}{BELOW}", entry.value),
        ..entry.clone()
    };
    // The first one says where the files are. A name with a dot is most often a file, and only for
    // one without a wildcard the disk can say.
    let wild = glob.contains(['*', '?', '[', '{']);
    match last(glob).contains('.') && (wild || !facts.holds_any(glob)) {
        true => vec![entry, below],
        false => vec![below, entry],
    }
}

/// The entries of `list` as their author wrote them, each with what stands for it.
pub(super) fn written(list: &[Text]) -> impl Iterator<Item = (&Text, &[Text])> {
    let same = |a: &Text, b: &Text| {
        let pair = |a: &Text, b: &Text| a.value.strip_suffix(BELOW) == Some(&b.value);
        a.key == b.key && a.source == b.source && (pair(a, b) || pair(b, a))
    };
    let both = list.chunk_by(same);
    both.filter_map(|both| Some((both.iter().min_by_key(|entry| entry.value.len())?, both)))
}
