use super::{Answers, CheckedInputs, combined_cargo_shape};
use fastgate_answer::Stamp;
use fastgate_tree::{
    AccessAnswers, Answer, Ask, Error, Fold, Label, Lane, Listing, Object, Projection, Result,
    Shape,
};
use fastgate_walk::{RunStart, Walked};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(in super::super) fn from_walk(walked: &Walked, answers: Vec<Answer>, lane: Lane) -> Answers {
    let shape = walked.shape().clone();
    let stamps = super::super::complete::stamps(walked, &shape).collect();
    Answers {
        shape,
        answers,
        stamps,
        lane,
    }
}

pub(super) fn subset(whole: &Answers, included: &Shape) -> Result<Answers> {
    let shape = included.clone();
    let (answers, stamps) = shape
        .labels()
        .map(|id| {
            let label = shape.label(id);
            let original = whole
                .shape
                .find(&label)
                .ok_or_else(|| Error::NotInShape(label.to_string()))?;
            Ok((
                project(&whole.answers[original.index()], shape.ask(id)),
                whole.stamps[original.index()],
            ))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .unzip();
    Ok(Answers {
        shape,
        answers,
        stamps,
        lane: whole.lane.clone(),
    })
}

fn project(answer: &Answer, ask: Ask) -> Answer {
    let Answer::Present(object) = answer else {
        return answer.clone();
    };
    let mut answer = Object {
        kind: object.kind,
        meta: object.meta.filter(|_| ask.wants_meta()),
        content: object.content.filter(|_| ask.wants_meta()),
        exec: object.exec.filter(|_| ask.contains(Ask::EXEC)),
        link: object.link.clone(),
        listing: object.listing.clone().filter(|_| ask.contains(Ask::LIST)),
        filesystem_kind: object
            .filesystem_kind
            .filter(|_| ask.contains(Ask::FILESYSTEM_KIND)),
        character_device: object
            .character_device
            .filter(|_| ask.wants_character_device()),
        stable_directory: object
            .stable_directory
            .filter(|_| ask.contains(Ask::STABLE_DIRECTORY)),
        host_pseudo_parent: object
            .host_pseudo_parent
            .filter(|_| ask.is_host_pseudo_parent()),
        anchor: object
            .anchor
            .filter(|_| ask.contains(Ask::DIRECTORY_ANCHOR)),
        controlling_terminal_device: ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE)
            && object.controlling_terminal_device,
        raw: object.raw,
        access: AccessAnswers::default(),
    };
    for mode in ask.accesses() {
        if let Some(errno) = object.access.result(mode) {
            answer.access.set(mode, errno);
        }
    }
    Answer::present(answer)
}

pub(super) fn combine(
    fresh: &Answers,
    reused: &[CheckedInputs],
    start: RunStart,
) -> Result<Answers> {
    check_count(&fresh.shape, &fresh.answers, &fresh.stamps)?;
    let shape = combined_cargo_shape(&fresh.shape, reused)?;
    let mut merged = fresh
        .shape
        .labels()
        .map(|id| {
            (
                fresh.shape.label(id),
                (fresh.answers[id.index()].clone(), fresh.stamps[id.index()]),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut lane = fresh.lane.clone();
    for proof in reused {
        check_count(&proof.shape, &proof.answers, &proof.stamps)?;
        lane = combine_lanes(lane, &proof.lane)?;
        add_reused(fresh, start, proof, &mut merged)?;
    }
    let (answers, stamps) = shape
        .labels()
        .map(|id| {
            let label = shape.label(id);
            merged
                .remove(&label)
                .ok_or_else(|| Error::MissingAnswer(label.to_string()))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .unzip();
    Ok(Answers {
        shape,
        answers,
        stamps,
        lane,
    })
}

fn add_reused(
    fresh: &Answers,
    start: RunStart,
    proof: &CheckedInputs,
    merged: &mut BTreeMap<Label, (Answer, Option<Stamp>)>,
) -> Result<()> {
    for id in proof.shape.labels() {
        let label = proof.shape.label(id);
        let answer = &proof.answers[id.index()];
        let stamp = proof.stamps[id.index()];
        if !stamp.is_some_and(|stamp| start.settled_before(&stamp))
            && !(matches!(answer, Answer::Absent) && settled_parent(proof, &label, start))
            && !fresh_corroborates(fresh, &label, proof.shape.ask(id), answer)
        {
            return Err(conflict(&label, "imported answer did not span the run"));
        }
        if let Some((held, held_stamp)) = merged.get_mut(&label) {
            join_field(held_stamp, &stamp)
                .ok_or_else(|| conflict(&label, "imported and fresh stamps disagree"))?;
            join_answer(held, answer)
                .ok_or_else(|| conflict(&label, "imported and fresh answers disagree"))?;
        } else {
            merged.insert(label, (answer.clone(), stamp));
        }
    }
    Ok(())
}

fn settled_parent(proof: &CheckedInputs, label: &Label, start: RunStart) -> bool {
    let Some((_, names)) = label.names().split_last() else {
        return false;
    };
    let Ok(parent) = Label::from_names(label.root().clone(), names.to_vec()) else {
        return false;
    };
    proof
        .shape
        .find(&parent)
        .and_then(|id| proof.stamps[id.index()])
        .is_some_and(|stamp| {
            stamp.kind() == fastgate_answer::Kind::Directory && start.settled_before(&stamp)
        })
}

fn fresh_corroborates(fresh: &Answers, label: &Label, ask: Ask, answer: &Answer) -> bool {
    let Some(id) = fresh
        .shape
        .find(label)
        .filter(|&id| fresh.shape.ask(id).contains(ask))
    else {
        return false;
    };
    let original = &fresh.answers[id.index()];
    let mut joined = original.clone();
    join_answer(&mut joined, answer).is_some() && joined == *original
}

fn conflict(label: &Label, field: &'static str) -> Error {
    Error::AnswerMismatch {
        label: label.to_string(),
        field,
    }
}

fn combine_lanes(mut held: Lane, next: &Lane) -> Result<Lane> {
    if held.projection() != Projection::Portable || next.projection() != Projection::Portable {
        return Err(Error::BadField("derived Cargo proof projection"));
    }
    if let Lane::Operational(reasons) = next {
        for reason in reasons.iter() {
            held = held.weaken(reason)?;
        }
    }
    Ok(held)
}

fn join_answer(held: &mut Answer, next: &Answer) -> Option<()> {
    if held == next {
        return Some(());
    }
    match (held, next) {
        (Answer::Present(held), Answer::Present(next)) if held.kind == next.kind => {
            join_object(held, next)
        }
        _ => None,
    }
}

fn join_object(held: &mut Object, next: &Object) -> Option<()> {
    join_field(&mut held.anchor, &next.anchor)?;
    join_field(&mut held.meta, &next.meta)?;
    join_field(&mut held.content, &next.content)?;
    join_field(&mut held.exec, &next.exec)?;
    join_field(&mut held.link, &next.link)?;
    join_portable_listing(&mut held.listing, &next.listing)?;
    join_field(&mut held.filesystem_kind, &next.filesystem_kind)?;
    join_field(&mut held.character_device, &next.character_device)?;
    join_field(&mut held.stable_directory, &next.stable_directory)?;
    join_field(&mut held.host_pseudo_parent, &next.host_pseudo_parent)?;
    join_field(&mut held.raw, &next.raw)?;
    held.controlling_terminal_device |= next.controlling_terminal_device;
    held.access.merge(&next.access)
}

fn join_portable_listing(held: &mut Option<Listing>, next: &Option<Listing>) -> Option<()> {
    match (held.as_ref(), next.as_ref()) {
        (Some(held), Some(next)) => (held.entries() == next.entries()).then_some(()),
        _ => join_field(held, next),
    }
}

fn join_field<T: Clone + Eq>(held: &mut Option<T>, next: &Option<T>) -> Option<()> {
    if let Some(next) = next {
        match held {
            Some(held) if held != next => return None,
            Some(_) => (),
            None => *held = Some(next.clone()),
        }
    }
    Some(())
}

fn check_count(shape: &Shape, answers: &[Answer], stamps: &[Option<Stamp>]) -> Result<()> {
    if shape.label_count() == answers.len() && answers.len() == stamps.len() {
        Ok(())
    } else {
        Err(Error::BadField("Cargo proof answer count"))
    }
}

impl Answers {
    pub(super) fn fold_portable(&self) -> Result<Fold<'_>> {
        check_count(&self.shape, &self.answers, &self.stamps)?;
        let mut fold = Fold::portable(&self.shape);
        for (id, answer) in self.shape.labels().zip(&self.answers) {
            fold.answer(id, answer)?;
        }
        Ok(fold)
    }
}
