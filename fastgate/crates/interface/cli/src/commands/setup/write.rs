//! What the setup choices hold now, what the picks would change, and the writing of those changes
//! into the home's `fastgate.toml` and `tui.toml`. Only a pick that differs from the file is
//! written, and a setting the file leaves unset stays unset while its pick is the recommended
//! option, so a later fastgate's better default still reaches it.

use super::choices::{Def, Offer, Spot, label};
use crate::commands::tui::settings;
use crate::frame::spec::Failure;
use fastgate_base::fs::atomic;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes::config as code};
use fastgate_store::{Home, Located};
use fastgate_workspace::config::edit::{self, Edit, Key, Setting};
use fastgate_workspace::config::global::GLOBAL_FILE;
use fastgate_workspace::config::load_global;
use fastgate_workspace::config::tree::Node;
use std::path::{Path, PathBuf};

/// The longest global settings file read; one that a person writes is far shorter.
const MAX_BYTES: usize = 1 << 20;

/// What the home's two settings files hold now.
#[derive(Debug, Clone)]
pub(super) struct Now {
    /// `theme` in `tui.toml`, as written.
    pub(super) theme: Option<String>,
    /// The text of the global `fastgate.toml`, empty when there is none.
    pub(super) global: String,
    /// What a load reads in that text, each key by its name of today.
    held: Node,
}

impl Now {
    /// Reads the home at `root`. The global file must load as fastgate reads it, so a pick is
    /// never made over a file that fastgate would refuse.
    pub(super) fn read(root: &Path) -> Result<Self, Failure> {
        let theme = settings::saved_theme(root)?;
        let held = load_global(root).map_err(Failure)?.tree;
        let path = root.join(GLOBAL_FILE);
        let global = match regular::read(&path, MAX_BYTES) {
            Ok(bytes) => String::from_utf8(bytes.unwrap_or_default())
                .map_err(|_| unusable(&path, "it is not UTF-8"))?,
            Err(Refused::TooLong) => return Err(unusable(&path, "it is longer than 1 MiB").into()),
            Err(Refused::NotRegular(what)) => {
                return Err(fastgate_store::fault::wrong_kind(&path, what).into());
            }
            Err(Refused::Failed(e)) => return Err(unusable(&path, &e.to_string()).into()),
        };
        Ok(Self {
            theme,
            global,
            held,
        })
    }

    /// `reserve.cpu` as the file writes it, which the cores of the choices beside it follow.
    pub(super) fn reserve_cpu(&self) -> Result<Option<String>, String> {
        let key = Key {
            table: "reserve",
            name: "cpu",
        };
        Ok(edit::value(&self.held, key)?.as_ref().map(label))
    }

    /// The value the files give `spot`, or `None` when they set none.
    pub(super) fn value(&self, spot: Spot) -> Result<Option<Setting>, String> {
        match spot {
            Spot::View => Ok(self.theme.clone().map(Setting::Text)),
            Spot::Global(key) => edit::value(&self.held, key),
        }
    }
}

/// One setting to write: `to` is `None` to remove it, so fastgate's default holds again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Change {
    pub(super) spot: Spot,
    pub(super) to: Option<Setting>,
}

impl Change {
    /// One line of the plan, such as `fastgate.toml: reserve.cpu = "50%"`.
    pub(super) fn line(&self) -> String {
        let file = match self.spot {
            Spot::View => "tui.toml",
            Spot::Global(_) => GLOBAL_FILE,
        };
        match &self.to {
            Some(to) => format!("{file}: {} = {to}", self.spot.name()),
            None => format!("{file}: remove {}, so the default holds", self.spot.name()),
        }
    }
}

/// What the files hold for one choice: its key, and its second key when it has one.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Held {
    pub(super) value: Option<Setting>,
    pub(super) also: Option<Setting>,
}

/// What `picked`, one option for each of `defs`, changes in the files that hold `held`.
pub(super) fn changes(defs: &[Def], picked: &[usize], held: &[Held]) -> Vec<Change> {
    let mut out = Vec::new();
    for ((def, &picked), held) in defs.iter().zip(picked).zip(held) {
        let Some(offer) = def.options.get(picked) else {
            continue;
        };
        let recommended = &def.options[def.recommended].value;
        // An option that sets the second key, such as passes turned off, leaves the first alone.
        let same = offer.also.is_some()
            || offer.value == held.value
            || (held.value.is_none() && offer.value == *recommended);
        if !same {
            // The recommended option is the default, so the key goes: a later fastgate's better
            // default then still reaches the file.
            let default = offer.value == *recommended && def.spot != Spot::View;
            out.push(Change {
                spot: def.spot,
                to: offer.value.clone().filter(|_| !default),
            });
        }
        if let Some((spot, to)) = def.also.zip(second(def, offer, &held.also)) {
            out.push(Change { spot, to });
        }
    }
    out
}

/// What a pick changes in its choice's second key: it sets the value its option names, and
/// removes a value another option of the choice set, as when passes are turned back on. A value
/// set some other way stays.
fn second(def: &Def, offer: &Offer, now: &Option<Setting>) -> Option<Option<Setting>> {
    if offer.also == *now {
        return None;
    }
    if offer.also.is_some() {
        return Some(offer.also.clone());
    }
    let ours = def
        .options
        .iter()
        .any(|o| o.also.is_some() && o.also == *now);
    ours.then_some(None)
}

/// The plan's lines, or one line that says nothing changes.
pub(super) fn plan(changes: &[Change]) -> Vec<String> {
    if changes.is_empty() {
        return vec!["nothing: every choice stays as it is".to_owned()];
    }
    changes.iter().map(Change::line).collect()
}

/// The keys `changes` take out of the global file, dotted.
#[cfg(any(feature = "schema", test))]
pub(super) fn removed(changes: &[Change]) -> Vec<String> {
    let keys = changes.iter().filter_map(|change| match change {
        Change {
            spot: Spot::Global(key),
            to: None,
        } => Some(key.to_string()),
        _ => None,
    });
    keys.collect()
}

/// Writes `changes` into the home, creating it on first use, and returns the files written. The
/// new global file is loaded before it replaces the old one, and again after, so a file that
/// fastgate would refuse is never left behind.
pub(super) fn write(
    located: &Located,
    now: &Now,
    changes: &[Change],
) -> Result<Vec<PathBuf>, Failure> {
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    let home = Home::open(located)?;
    let mut files = Vec::new();
    let edits = changes.iter().filter_map(|change| match change.spot {
        Spot::Global(key) => Some(Edit {
            key,
            to: change.to.clone(),
        }),
        Spot::View => None,
    });
    let edits: Vec<Edit<'_>> = edits.collect();
    if !edits.is_empty() {
        let path = home.root().join(GLOBAL_FILE);
        let text = edit::edited(&now.global, &edits).map_err(|why| unusable(&path, &why))?;
        loads(&text)?;
        // The write has landed even when its folder flush failed; a setting lost to a power cut
        // is only chosen again.
        let _landed = atomic::write(&path, text.as_bytes())?;
        load_global(home.root()).map_err(Failure)?;
        files.push(path);
    }
    for change in changes {
        if let (Spot::View, Some(to)) = (change.spot, &change.to) {
            files.push(settings::save_theme(&home, &label(to))?);
        }
    }
    Ok(files)
}

/// Whether `text` loads as a global settings file, tried in a folder of its own.
fn loads(text: &str) -> Result<(), Failure> {
    let failed = |e: std::io::Error| {
        Failure::from(Diagnostic::error(
            &code::UNREADABLE,
            format!("the new settings could not be tried: {e}"),
        ))
    };
    let trial = tempfile::tempdir().map_err(failed)?;
    std::fs::write(trial.path().join(GLOBAL_FILE), text).map_err(failed)?;
    load_global(trial.path()).map(|_| ()).map_err(Failure)
}

/// The global settings file at `path` cannot be used, and why.
fn unusable(path: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UNREADABLE,
        format!("{} cannot be used: {why}", path.display()),
    )
    .at(Location::file(path))
    .boxed()
}
