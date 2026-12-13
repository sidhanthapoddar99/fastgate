use super::{InputStamp, fingerprint::missing_digest, forbidden, recheck_input_at};
use crate::Unkeyable;
use std::{
    cmp::Ordering,
    path::Path,
    sync::OnceLock,
    time::{Instant, SystemTime},
};

/// Compare the recorded and current declared inventories at the first differing key.
pub fn compare_inputs(saved: &[InputStamp], current: &[InputStamp]) -> Result<(), String> {
    let matching = saved
        .iter()
        .zip(current)
        .take_while(|(old, new)| old == new)
        .count();
    match (saved.get(matching), current.get(matching)) {
        (None, None) => Ok(()),
        (Some(old), Some(new)) => Err(match old.key().cmp(&new.key()) {
            Ordering::Equal => changed(old, new),
            Ordering::Less => removed(old),
            Ordering::Greater => added(new),
        }),
        (Some(old), None) => Err(removed(old)),
        (None, Some(new)) => Err(added(new)),
    }
}

fn changed(old: &InputStamp, new: &InputStamp) -> String {
    format!(
        "{} changed (old {}, new {})",
        label(old),
        state(old),
        state(new)
    )
}

fn removed(old: &InputStamp) -> String {
    format!(
        "{} left the inventory (old {}, new unlisted)",
        label(old),
        state(old)
    )
}

fn added(new: &InputStamp) -> String {
    format!(
        "{} entered the inventory (old unlisted, new {})",
        label(new),
        state(new)
    )
}

fn label(stamp: &InputStamp) -> String {
    let (path, kind) = stamp.key();
    if forbidden(path) {
        return format!("a private input ({kind:?})");
    }
    format!("input {path:?} ({kind:?})")
}

fn state(stamp: &InputStamp) -> String {
    if stamp.digest == missing_digest() {
        return "missing".into();
    }
    let mut description = String::from("fingerprint ");
    fastgate_base::hex::push(&mut description, stamp.digest);
    description
}

/// Refresh only stat memos and report the first input whose fingerprint cannot be matched.
/// The supplied clock controls when metadata is old enough to reuse a fingerprint.
pub fn verify_inputs_at(
    root: &Path,
    inputs: &mut [InputStamp],
    until: Instant,
    now: SystemTime,
) -> Result<bool, String> {
    let root = fastgate_base::path::canonical(root)
        .map_err(|error| format!("the input root could not be resolved ({error})"))?;
    if inputs.is_empty() {
        return Err("the pass recorded no inputs to verify".into());
    }
    let mut updated = false;
    for input in inputs {
        let current = crate::probe::remaining(until)
            .and_then(|_| {
                recheck_input_at(&root, root.join(&input.path), input.kind, Some(input), now)
            })
            .map_err(|error| unknown(input, &error))?;
        if current.digest != input.digest {
            return Err(changed(input, &current));
        }
        updated |= !input.same_revision(&current);
        input.memo = current.memo;
    }
    Ok(updated)
}

/// Checks `input` against the look at its path that `cell` keeps, or makes that look. Passes of
/// several targets that name one compiled file or watched folder so read it once per moment.
pub(crate) fn verify_shared(
    root: &Path,
    input: &InputStamp,
    cell: &OnceLock<Result<InputStamp, Unkeyable>>,
    until: Instant,
) -> Result<(), String> {
    crate::probe::remaining(until).map_err(|error| unknown(input, &error))?;
    let look = cell.get_or_init(|| {
        let path = root.join(&input.path);
        recheck_input_at(root, path, input.kind, Some(input), SystemTime::now())
            .map_err(|error| Unkeyable(error.to_string()))
    });
    match look {
        Ok(current) if current.digest == input.digest => Ok(()),
        Ok(current) => Err(changed(input, current)),
        Err(why) => Err(unknown(input, &why.0)),
    }
}

fn unknown(input: &InputStamp, why: &dyn std::fmt::Display) -> String {
    format!(
        "{} could not be rechecked (old {}, new unknown, {why})",
        label(input),
        state(input)
    )
}

pub fn inputs_match(root: &Path, inputs: &[InputStamp], until: Instant) -> bool {
    refresh_inputs(root, &mut inputs.to_vec(), until).is_some()
}

pub fn refresh_inputs(root: &Path, inputs: &mut [InputStamp], until: Instant) -> Option<bool> {
    refresh_inputs_at(root, inputs, until, SystemTime::now())
}

pub fn refresh_inputs_at(
    root: &Path,
    inputs: &mut [InputStamp],
    until: Instant,
    now: SystemTime,
) -> Option<bool> {
    verify_inputs_at(root, inputs, until, now).ok()
}
