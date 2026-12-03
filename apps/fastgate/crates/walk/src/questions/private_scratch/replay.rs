//! Interleaves output creations with the questions that consumed them.

use super::{Handling, Scratch, is_pair, refused};
use crate::Refusal;
use crate::questions::{Walker, changes};
use fastgate_observe::{Question, QuestionLog};

impl Walker<'_, '_> {
    pub(in crate::questions) fn walk_private(
        &mut self,
        log: &QuestionLog,
        mut scratch: Scratch<'_>,
    ) -> Result<(), Refusal> {
        let mut events = sequence(log).into_iter().peekable();
        while let Some((question, event)) = events.next() {
            if is_pair(question) {
                let peer = events.peek().map(|(next, _)| *next).filter(|next| {
                    next.order == question.order
                        && next.pid == question.pid
                        && next.call == question.call
                });
                let touches =
                    scratch.touches(question) || peer.is_some_and(|peer| scratch.touches(peer));
                if touches {
                    let peer =
                        peer.ok_or_else(|| refused(question, &changes::spelled(question)))?;
                    events.next();
                    scratch.pair(question, peer)?;
                    continue;
                }
            }
            if !self.go_cpu.is_resource_open(question.order) {
                self.private_event(&mut scratch, question, event)?;
            }
        }
        Ok(())
    }

    fn private_event(
        &mut self,
        scratch: &mut Scratch<'_>,
        question: &Question,
        event: Event,
    ) -> Result<(), Refusal> {
        let role = match event {
            Event::Question(role) => role,
            Event::Output => changes::Role::Makes,
        };
        match scratch.question(question, role)? {
            Handling::Output => Ok(()),
            Handling::External(question) => self.question(&question, role),
            Handling::Ordinary => match event {
                Event::Question(_) => self.question(question, role),
                Event::Output => self.folder_of(question),
            },
        }
    }
}

#[derive(Clone, Copy)]
enum Event {
    Question(changes::Role),
    Output,
}

fn sequence(log: &QuestionLog) -> Vec<(&Question, Event)> {
    let questions = log.questions();
    let mut events = questions
        .iter()
        .enumerate()
        .map(|(index, question)| (question, Event::Question(changes::role(questions, index))))
        .chain(
            log.outputs()
                .iter()
                .map(|question| (question, Event::Output)),
        )
        .collect::<Vec<_>>();
    events.sort_by_key(|(question, _)| question.order);
    events
}
