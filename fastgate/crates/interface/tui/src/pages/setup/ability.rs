//! What fastgate can use on this machine, in plain words. The document's own words name parts of
//! the system, so they stand in the help, and the rows say what it means for a person.

use crate::cx::{Cx, Gap, disks_of};
use fastgate_status::{Capability, DiskView, Part, Switch};

pub(super) struct Ability {
    /// Stable, for the row's identity.
    pub(super) name: String,
    pub(super) title: String,
    /// For the row that names several at once.
    pub(super) short: String,
    pub(super) state: Switch,
    /// How it works while it is on, else why it does not.
    pub(super) how: String,
    /// What the document says, when `how` says it in other words.
    pub(super) own: Option<String>,
    /// What the view itself cannot show without it.
    pub(super) without: Option<&'static str>,
    pub(super) enable: Option<String>,
    /// What to expect of that command.
    pub(super) then: Option<&'static str>,
    /// What the person still has to do, once that command has done its part.
    pub(super) waits: Option<String>,
}

impl Ability {
    /// The command that turns it on now.
    pub(super) fn repair(&self) -> Option<&String> {
        self.enable.as_ref().filter(|_| self.state != Switch::On)
    }
}

/// What needs a person first: off, then unknown, then on.
pub(super) fn all(cx: &Cx<'_>) -> Vec<Ability> {
    let mut found: Vec<Ability> = cx.doc.capabilities.iter().map(ability).collect();
    found.extend(wear(cx));
    found.sort_by_key(|a| match a.state {
        Switch::Off => 0,
        Switch::Unknown => 1,
        Switch::On => 2,
    });
    found
}

/// The title, and the short name for a row with several.
fn titles(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "systemd-scopes" => ("Stop and measure each run as a whole", "whole runs"),
        "io-accounting" => ("Bytes a run is writing right now", "bytes right now"),
        "pressure" => ("Hold new runs when memory is short", "memory watch"),
        "write-cap" => ("Hold a run to its write limit", "write limit"),
        "memory-cap" => ("Hold a run to its memory limit", "memory limit"),
        "db-broker" => ("Test databases", "test databases"),
        _ => return None,
    })
}

/// What the row says of an ability that is set up and not on yet.
const WAITS: &str = "set up; works after your next login";

/// `None` for a name or a state that this view has no words for.
fn plain(c: &Capability) -> Option<&'static str> {
    Some(match (c.name.as_str(), c.state) {
        ("systemd-scopes", Switch::On) => "systemd keeps each run's programs together",
        ("systemd-scopes", Switch::Off) => {
            "systemd does not answer for your user, so nothing measures a run's processor and memory"
        }
        ("io-accounting", Switch::On) => "systemd counts them while the run works",
        ("io-accounting", Switch::Off) => "systemd does not share the disk counter with your user",
        ("pressure", Switch::On) => "Linux says when programs must wait for memory",
        ("pressure", Switch::Off) => "this Linux does not say when programs wait for memory",
        ("write-cap", Switch::On) => {
            "fastgate counts as it runs, and can miss a very short program"
        }
        ("write-cap", Switch::Off) => "this system has no counter for what a run writes",
        ("write-cap", Switch::Unknown) => "the counter for what a run writes could not be read",
        ("memory-cap", Switch::On) if c.title.contains("advisory") => {
            "fastgate looks at its memory, and stops it over the limit"
        }
        ("memory-cap", Switch::On) => "the system itself holds the limit",
        ("memory-cap", Switch::Off) => "nothing holds the limit on this system",
        ("db-broker", Switch::Off) => "fastgate cannot do this on this system yet",
        _ => return None,
    })
}

fn ability(c: &Capability) -> Ability {
    let words = plain(c);
    let (title, short) = titles(&c.name).map_or_else(
        || (c.title.clone(), c.title.clone()),
        |(title, short)| (title.into(), short.into()),
    );
    let writes = c.name == "io-accounting";
    let waits = c.waits_for.clone().filter(|_| c.state != Switch::On);
    Ability {
        name: c.name.clone(),
        title,
        short,
        state: c.state,
        how: match &waits {
            Some(_) => WAITS.to_owned(),
            None => words.map_or_else(|| c.detail.clone(), str::to_owned),
        },
        own: words.map(|_| c.detail.clone()),
        without: writes.then_some(
            "Most runs show `not recorded` for what they wrote, because fastgate can count it only \
             while one target runs alone. Now cannot show how fast fastgate writes.",
        ),
        enable: c.enable.clone(),
        then: writes.then_some(
            "It shows the change, asks for a yes and then for your password. It works after your \
             next login.",
        ),
        waits,
    }
}

/// One for each disk that fastgate's home is on. None where there is no way to ask a disk.
fn wear(cx: &Cx<'_>) -> Vec<Ability> {
    let asked = cx.disks();
    let asked = asked.and_then(|disks| Ok((disks, disks_of(disks, "home")?)));
    let (disks, names) = match asked {
        Ok(asked) => asked,
        Err(Gap::Unknown(why)) => return vec![worn("", None, Err((why, None)))],
        Err(Gap::Reading | Gap::Nothing(_)) => return Vec::new(),
    };
    let on_it = |d: &&DiskView| names.contains(&d.name);
    let several = names.len() > 1;
    let one = |d: &DiskView| {
        let asked = match &d.wear {
            Part::Read(_) => Ok(()),
            Part::None { why } | Part::Unknown { why } => Err((why.clone(), d.wear_fix.clone())),
        };
        worn(&d.name, several.then_some(d.name.as_str()), asked)
    };
    disks.disks.iter().filter(on_it).map(one).collect()
}

/// `several`: its name, when there is more than one disk to tell apart.
fn worn(name: &str, several: Option<&str>, asked: Result<(), (String, Option<String>)>) -> Ability {
    let (state, how, enable) = match asked {
        Ok(()) => (
            Switch::On,
            "the disk says so itself, and no password is needed".to_owned(),
            None,
        ),
        Err((why, enable)) => (Switch::Unknown, why, enable),
    };
    Ability {
        name: format!("wear-{name}"),
        title: several.map_or_else(
            || "How worn the disk is".to_owned(),
            |name| format!("How worn the disk {name} is"),
        ),
        short: several.map_or_else(|| "disk wear".to_owned(), |name| format!("wear of {name}")),
        state,
        how,
        own: None,
        without: Some("Disk cannot say how much of the disk's life is used."),
        enable,
        then: None,
        waits: None,
    }
}
