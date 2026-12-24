//! What can make a Rust target reuse its passes: by itself any edit in the checkout runs it again,
//! and with its inputs declared only an edit of those.

use crate::copy::quote;
use crate::cx::Cx;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::setup::setting::changed;
use crate::theme::Role;
use fastgate_status::ConfigView;

/// Lets a Rust target keep its pass over an edit outside its declared inputs.
const LINE: &str = "cache-inputs = \"declared\"";

/// A target's name holds only letters, digits, `-` and `_`, so it needs no quotes.
fn table(target: &str) -> String {
    format!("[target.{target}]")
}

/// What the page asks a person to have in the file, so that a test can load it.
pub fn suggested_config(target: &str) -> String {
    format!("{}\n{LINE}\n", table(target))
}

/// A target with one of these set either keeps its pass over such an edit already, or never can.
const BLOCKS: [&str; 2] = ["cache-inputs", "case-wrap"];

/// How to let this target of this project reuse its passes. Nothing where its settings are not in
/// view, or do not allow it.
pub(super) fn way(cx: &Cx<'_>, project: &str, target: &str) -> Option<Group> {
    let here = cx.facts.here.as_deref() == Some(project);
    let config = cx.config().ok().filter(|_| here)?;
    if !is_rust(config, target) || !allowed(config, target) {
        return None;
    }
    let file = cx.facts.names.path(&file(config, target));
    Some(vec![
        Fact::new("One way", LINE),
        Fact::new("Goes under", format!("{} in {file}", table(target))),
        Fact::new(
            "Then",
            "Only an edit of a file it declares runs it again, not any edit.",
        ),
        Fact::new("Careful", CAREFUL).colour(Role::Warn),
        Fact::new("Try it with", try_it(target)),
    ])
}

const CAREFUL: &str = "A file that it reads and does not declare can then change, and the old pass \
                       still counts. The command under this skips nothing: run it after real \
                       changes over some days, and see whether its \"agreement\" holds.";

fn try_it(target: &str) -> String {
    format!("fastgate run --cache-shadow --json {}", quote(target))
}

fn is_rust(config: &ConfigView, target: &str) -> bool {
    let runner = format!("target.{target}.runner");
    let found = config.rows.iter().find(|r| r.key == runner);
    found.is_some_and(|r| r.value.trim_matches('"') == "rust")
}

/// Whether nothing in its settings declares its inputs already, or forbids reuse.
fn allowed(config: &ConfigView, target: &str) -> bool {
    let table = format!("target.{target}.");
    let own = config.rows.iter().filter(|r| changed(r));
    let sets = |prefix: &str| own.clone().any(|r| r.key.starts_with(prefix));
    let blocked = own.clone().any(|r| {
        let Some(key) = r.key.strip_prefix(&table) else {
            return false;
        };
        // A list has one row for each of its items.
        match key.split(['.', '[']).next().unwrap_or(key) {
            // A key of declared inputs needs to know what each step reads.
            "needs" => !sets(&format!("step.{}.inputs", r.value.trim_matches('"'))),
            // Only through a wrapper does a Rust target reach a database, which no key holds.
            "wrap" => sets("database."),
            name => BLOCKS.contains(&name),
        }
    });
    // A target that a tree outside the checkout feeds cannot reuse.
    let outside = own.clone().any(|r| {
        let targets = r.key.starts_with("external.") && r.key.contains(".targets");
        targets && r.value.trim_matches('"') == target
    });
    !blocked && !outside
}

/// The file that holds the target's table, when it is a TOML file.
fn file(config: &ConfigView, target: &str) -> String {
    let table = format!("target.{target}.");
    let mut own = config.rows.iter().filter(|r| r.key.starts_with(&table));
    let found = own.find_map(|r| {
        let end = r.source.find(".toml:")?;
        Some(r.source[..end + ".toml".len()].to_owned())
    });
    found.unwrap_or_else(|| "fastgate.toml".into())
}
