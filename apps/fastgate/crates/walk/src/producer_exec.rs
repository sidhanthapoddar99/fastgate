//! Prove the one executable that a case received from its retired producer.

use crate::{
    Refusal,
    live::{Ending, Live, Step},
};
use fastgate_answer::{Kind, LastLink, Stamp};
use fastgate_observe::{
    Base, InputKind, Kernel, Question, QuestionLog,
    ordinary::{InputStamp, declared_input},
};
use std::path::{Path, PathBuf};

/// A content and identity check for a named file witnessed by the same run's producer.
pub struct ProducedImage {
    path: PathBuf,
    stamp: Stamp,
}

impl ProducedImage {
    /// The caller supplies a witness from the exact retired producer, while holding its generation.
    pub fn pin(checkout: &Path, saved: &InputStamp) -> Result<Self, Refusal> {
        let (path, kind) = saved.key();
        if !path.is_absolute() || !path.starts_with(checkout) || kind != InputKind::FileBytes {
            return Err(unproved(path));
        }
        let mut live = Live::new()?;
        let before = revision(&mut live, path)?;
        let current =
            declared_input(checkout, path.to_owned(), kind).map_err(|_| unproved(path))?;
        if &current != saved
            || !current.same_revision(saved)
            || revision(&mut live, path)? != before
        {
            return Err(unproved(path));
        }
        Ok(Self {
            path: path.to_owned(),
            stamp: before,
        })
    }

    pub(crate) fn binding<'a>(&'a self, log: &'a QuestionLog) -> Result<BoundExec<'a>, Refusal> {
        let Some(exec) = log.recorded_payload_exec() else {
            return Err(unproved(&self.path));
        };
        let actual = match &exec.kernel {
            Some(Kernel::Path(path)) => path == &self.path,
            None => true,
            Some(_) => false,
        };
        if !matches!(exec.base, Base::Root) || exec.path != self.path || !actual {
            return Err(unproved(&self.path));
        }
        Ok(BoundExec {
            image: self,
            question: exec,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BoundExec<'a> {
    image: &'a ProducedImage,
    question: &'a Question,
}

impl BoundExec<'_> {
    pub(crate) fn applies(&self, question: &Question) -> bool {
        std::ptr::eq(question, self.question)
    }

    pub(crate) fn verify(&self, stamp: Stamp) -> Result<(), Refusal> {
        if stamp != self.image.stamp {
            return Err(unproved(&self.image.path));
        }
        Ok(())
    }
}

fn revision(live: &mut Live, path: &Path) -> Result<Stamp, Refusal> {
    let trail = live.resolve(path, LastLink::Stop)?;
    let Ending::Found { spot, stamp } = trail.end else {
        return Err(unproved(path));
    };
    if spot.path != path
        || stamp.kind() != Kind::File
        || stamp.mode() & 0o111 == 0
        || trail
            .steps
            .iter()
            .any(|step| matches!(step, Step::Link { .. }))
    {
        return Err(unproved(path));
    }
    Ok(stamp)
}

fn unproved(path: &Path) -> Refusal {
    Refusal::Unanswerable {
        label: path.to_string_lossy().into_owned(),
        field: "retired Rust producer executable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Certified, Roots, walk_questions};
    use fastgate_observe::{Act, Follow, Outcome};
    use fastgate_tree::{Ask, Label, Root};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn produced_exec_does_not_project_an_ordinary_read_of_that_image() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        let path = target.join("program");
        fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let saved = declared_input(&root, path.clone(), InputKind::FileBytes).unwrap();
        let image = ProducedImage::pin(&root, &saved).unwrap();
        let opened = Question {
            order: 2,
            pid: 1,
            act: Act::Open,
            call: "openat",
            base: Base::Root,
            path: path.clone(),
            flags: "O_RDONLY".into(),
            follow: Follow::Follow,
            outcome: Outcome::Ok,
            kernel: Some(Kernel::Path(path.clone())),
        };
        let exec = Question {
            order: 1,
            act: Act::Exec,
            call: "execve",
            flags: String::new(),
            kernel: None,
            ..opened.clone()
        };
        let log = QuestionLog::from_parts(
            root.clone(),
            root.clone(),
            vec![exec, opened],
            Vec::new(),
            0,
        );
        let roots = Roots::new(&root).unwrap();
        let walk = || {
            walk_questions(
                std::slice::from_ref(&log),
                &roots,
                Certified::default(),
                None,
                Some(BoundExec {
                    image: &image,
                    question: &log.questions()[0],
                }),
            )
        };
        let walked = walk().unwrap();
        let shape = walked.shape();
        let label = Label::new(Root::Checkout, b"target/program").unwrap();
        let ask = shape.ask(shape.find(&label).unwrap());
        assert!(ask.contains(Ask::READ));
        assert!(!ask.contains(Ask::EXEC));
        fs::write(&path, b"#!/bin/sh\nexit 2\n").unwrap();
        assert!(walk().is_err());
    }
}
