//! What the setup choices hold now, what the picks would change, and the writing of those changes
//! into the home's `fastgate.yaml` and `tui.toml`. Only a pick that differs from the file is
//! written, and a setting the file leaves unset stays unset while its pick is the recommended
//! option, so a later fastgate's better default still reaches it.

use super::choices::{Def, Spot, label};
use crate::commands::tui::settings;
use crate::frame::spec::Failure;
use fastgate_base::config_files::MAIN;
use fastgate_base::fs::atomic;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, Severity, codes::config as code};
use fastgate_store::{Home, Located};
use fastgate_workspace::config::edit::{self, ByHand, Edit, Setting};
use fastgate_workspace::config::form::home::{checked, old_alone, wants_migration};
use std::path::{Path, PathBuf};

/// The longest settings file read; one that a person writes is far shorter.
const MAX_BYTES: usize = 1 << 20;

/// What the home's two settings files hold now.
#[derive(Debug, Clone)]
pub(super) struct Now {
    /// `theme` in `tui.toml`, as written.
    pub(super) theme: Option<String>,
    /// The path of `fastgate.yaml`, and its text, empty when there is none.
    path: PathBuf,
    text: String,
}

impl Now {
    /// Reads the home at `root`. Its `fastgate.yaml` must be one that fastgate reads, so a pick is
    /// never made over a file that it would refuse, nor beside one of an older fastgate.
    pub(super) fn read(root: &Path) -> Result<Self, Failure> {
        if let Some(old) = old_alone(root) {
            let mut why = wants_migration(&old);
            why.severity = Severity::Error;
            return Err(why.into());
        }
        let theme = settings::saved_theme(root)?;
        let path = root.join(MAIN);
        let text = match regular::read(&path, MAX_BYTES) {
            Ok(bytes) => String::from_utf8(bytes.unwrap_or_default())
                .map_err(|_| unusable(&path, "it is not UTF-8"))?,
            Err(Refused::TooLong) => return Err(unusable(&path, "it is longer than 1 MiB").into()),
            Err(Refused::NotRegular(what)) => {
                return Err(fastgate_store::fault::wrong_kind(&path, what).into());
            }
            Err(Refused::Failed(e)) => return Err(unusable(&path, &e.to_string()).into()),
        };
        checked(&text, &path).map_err(Failure)?;
        Ok(Self { theme, path, text })
    }

    /// `reserve.cpu` as the file writes it, which the cores of the choices beside it follow.
    pub(super) fn reserve_cpu(&self) -> Result<Option<String>, Failure> {
        let cpu = self.value(Spot::Home("reserve.cpu"))?;
        Ok(cpu.as_ref().map(label))
    }

    /// The value the files give `spot`, or `None` when they set none.
    pub(super) fn value(&self, spot: Spot) -> Result<Option<Setting>, Failure> {
        match spot {
            Spot::View => Ok(self.theme.clone().map(Setting::Text)),
            Spot::Home(key) => {
                let value = edit::value(&self.text, key);
                value.map_err(|why| by_hand(&self.path, &why).into())
            }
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
    /// One line of the plan, such as `fastgate.yaml: reserve.cpu: 50%`.
    pub(super) fn line(&self) -> String {
        let name = self.spot.name();
        match (self.spot, &self.to) {
            (Spot::View, Some(to)) => format!("tui.toml: {name} = \"{}\"", label(to)),
            (Spot::View, None) => format!("tui.toml: remove {name}, so the default holds"),
            (Spot::Home(_), Some(to)) => format!("{MAIN}: {name}: {to}"),
            (Spot::Home(_), None) => format!("{MAIN}: remove {name}, so the default holds"),
        }
    }
}

/// What `picked`, one option for each of `defs`, changes in the files that hold `held`, one value
/// for each of `defs`.
pub(super) fn changes(defs: &[Def], picked: &[usize], held: &[Option<Setting>]) -> Vec<Change> {
    let mut out = Vec::new();
    for ((def, &picked), held) in defs.iter().zip(picked).zip(held) {
        let Some(offer) = def.options.get(picked) else {
            continue;
        };
        let recommended = &def.options[def.recommended].value;
        let same = offer.value == *held || (held.is_none() && offer.value == *recommended);
        if !same {
            // The recommended option is the default, so the key goes: a later fastgate's better
            // default then still reaches the file.
            let default = offer.value == *recommended && def.spot != Spot::View;
            out.push(Change {
                spot: def.spot,
                to: offer.value.clone().filter(|_| !default),
            });
        }
    }
    out
}

/// The plan's lines, or one line that says nothing changes.
pub(super) fn plan(changes: &[Change]) -> Vec<String> {
    if changes.is_empty() {
        return vec!["nothing: every choice stays as it is".to_owned()];
    }
    changes.iter().map(Change::line).collect()
}

/// The keys `changes` take out of `fastgate.yaml`, with dots.
#[cfg(any(feature = "schema", test))]
pub(super) fn removed(changes: &[Change]) -> Vec<String> {
    let keys = changes.iter().filter_map(|change| match change {
        Change {
            spot: Spot::Home(key),
            to: None,
        } => Some((*key).to_owned()),
        _ => None,
    });
    keys.collect()
}

/// Writes `changes` into the home, creating it on first use, and returns the files written. The
/// new `fastgate.yaml` is read before it replaces the old one, so a file that fastgate would refuse
/// is never left behind, and one that can't be edited stays as it is.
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
        Spot::Home(key) => Some(Edit {
            key,
            to: change.to.clone(),
        }),
        Spot::View => None,
    });
    let edits: Vec<Edit<'_>> = edits.collect();
    if !edits.is_empty() {
        let path = home.root().join(MAIN);
        let text = edit::edited(&now.text, &edits).map_err(|why| by_hand(&path, &why))?;
        checked(&text, &path).map_err(Failure)?;
        // The write has landed even when its folder flush failed; a setting lost to a power cut
        // is only chosen again.
        let _landed = atomic::write(&path, text.as_bytes())?;
        files.push(path);
    }
    for change in changes {
        if let (Spot::View, Some(to)) = (change.spot, &change.to) {
            files.push(settings::save_theme(&home, &label(to))?);
        }
    }
    Ok(files)
}

/// The file at `path` holds something that is changed by hand alone: where, and why.
fn by_hand(path: &Path, why: &ByHand) -> Box<Diagnostic> {
    let line = u32::try_from(why.line).unwrap_or(u32::MAX);
    let cause = format!("{} was not changed: {why}", path.display());
    Diagnostic::error(&code::UNREADABLE, cause)
        .at(Location::file(path).at(line, 1))
        .boxed()
}

/// The settings file at `path` cannot be used, and why.
fn unusable(path: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UNREADABLE,
        format!("{} cannot be used: {why}", path.display()),
    )
    .at(Location::file(path))
    .boxed()
}
