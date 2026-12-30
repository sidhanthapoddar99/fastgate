//! Only facts that a reader distinguishes need a name here.

use std::borrow::Cow;

pub const GIT: &str = "git";
pub const SERVICES: &str = "git behind its services";
pub const SELECTION: &str = "Git refs, HEAD and index";
pub const COMPARISON: &str = "Git comparison files";
pub(crate) const LISTED: &str = "every listed file";
pub(crate) const IGNORED: &str = "every ignored file";
pub(crate) const GIT_STATE: &str = "Git's own state";
pub(crate) const PLACE: &str = "the checkout's place";
pub(crate) const PROGRAM: &str = "the fastgate program";
pub const WRAP: &str = "the variables that its `wrap` sets";
pub const ABSENT: &str = "absent data file";
pub const IGNORE: &str = ".fastignore";
pub const LOOKS: &str = "looks";
pub const MISE: &str = "the variables that mise sets";
pub const MISE_TOOLS: &str = "the tools that mise uses";
pub(super) const TOOLCHAIN: &str = "toolchain";

const TARGETS: &str = "the packages or their test targets";
const RECIPE: &str = "recipe ";
const RESOURCE: &str = "resource ";
const IMAGE: &str = "image of ";
const DATA: &str = "cache.data-names:";

pub fn recipe(name: &str) -> String {
    format!("{RECIPE}{name}")
}

pub fn recipe_name(fact: &str) -> Option<&str> {
    fact.strip_prefix(RECIPE)
}

pub fn resource(name: &str) -> String {
    format!("{RESOURCE}{name}")
}

pub fn resource_name(fact: &str) -> Option<&str> {
    fact.strip_prefix(RESOURCE)
}

pub fn image(engine: &str, name: &str) -> String {
    format!("{IMAGE}{engine}: {name}")
}

pub fn image_name(fact: &str) -> Option<&str> {
    fact.strip_prefix(IMAGE)?
        .split_once(": ")
        .map(|(_, name)| name)
}

pub fn data_names(source: &str) -> String {
    format!("{DATA}{source}")
}

pub(super) const NAMED: &[(&str, &str)] = &[
    (GIT, "Git state"),
    (SERVICES, "Git state behind the services"),
    (SELECTION, SELECTION),
    (COMPARISON, COMPARISON),
    (
        LISTED,
        "the files Git lists (all count because this target always runs)",
    ),
    (
        IGNORED,
        "the files Git ignores (all count because this target always runs)",
    ),
    (GIT_STATE, GIT_STATE),
    (PLACE, PLACE),
    (PROGRAM, PROGRAM),
    (WRAP, WRAP),
    (ABSENT, "the absent data files"),
    (DATA, "the names in `data-names`"),
    (IGNORE, "the .fastignore rules"),
    (LOOKS, "the paths in `looks`"),
];

/// Facts with an exact word only while a command runs. Between two runs they count as the toolchain,
/// as in the notes of the passes that are stored already.
const DURING: &[(&str, &str)] = &[
    (MISE, MISE),
    (MISE_TOOLS, MISE_TOOLS),
    ("build targets", TARGETS),
    ("group targets", TARGETS),
];

/// The name to keep beside the key. A source path and the names it declares stay private.
pub(super) fn part(name: &str) -> &str {
    if name.starts_with(DATA) {
        DATA
    } else if recipe_name(name).is_some()
        || resource_name(name).is_some()
        || name.starts_with(IMAGE)
        || NAMED.iter().any(|&(key, _)| name == key)
    {
        name
    } else {
        TOOLCHAIN
    }
}

/// The words for a note's part. Never echo an unknown name, which could be a private path.
pub(super) fn word(name: &str) -> Cow<'_, str> {
    if let Some(image) = image_name(name) {
        return format!("the image `{image}`").into();
    }
    if recipe_name(name).is_some() || resource_name(name).is_some() {
        return name.into();
    }
    let found = NAMED.iter().find(|&&(key, _)| name == key);
    found.map_or(TOOLCHAIN, |&(_, word)| word).into()
}

/// For unequal lists, name the first change on the longer side so an insertion names the new fact.
pub fn changed<'a>(before: &'a [(String, String)], after: &'a [(String, String)]) -> Cow<'a, str> {
    let at = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let longer = if after.len() > before.len() {
        after
    } else {
        before
    };
    let name = longer.get(at).map_or(TOOLCHAIN, |(name, _)| name.as_str());
    if let Some(&(_, word)) = DURING.iter().find(|&&(key, _)| name == key) {
        return word.into();
    }
    match part(name) {
        TOOLCHAIN => "the toolchain".into(),
        group => word(group),
    }
}
