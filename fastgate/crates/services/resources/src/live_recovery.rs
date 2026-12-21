//! A real local Docker engine. No network, base image pull or process startup.
use super::*;
use crate::cleanup::Engine;
use std::cell::RefCell;

struct Fixture<'a> {
    engine: &'a Engine,
    image: String,
    id: Option<String>,
    volume: Option<String>,
}

impl Drop for Fixture<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            let _ = self.engine.command(&["rm", "-f", "-v", id]);
        }
        if let Some(volume) = &self.volume {
            let _ = self.engine.command(&["volume", "rm", volume]);
        }
        let _ = self.engine.command(&["image", "rm", &self.image]);
    }
}

struct Pending(RefCell<String>);
impl Journal for Pending {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        assert_eq!(old, Some(self.0.borrow().as_str()));
        self.0.replace(new.unwrap().to_owned());
        Ok(())
    }
}

#[test]
fn recover_an_interrupted_create_and_verify_its_anonymous_volume_is_gone() {
    recover(false);
}

#[test]
fn recover_a_volume_left_after_the_container_was_removed() {
    recover(true);
}

fn recover(interrupted: bool) {
    let engine = Engine::connect().unwrap();
    let owner = Owner::new("fixture", engine.identity(), "test", 1);
    let mut intent = owner.intent("mail", 1 << 26);
    let name = format!("resources-{}", intent.token);
    let mut fixture = Fixture {
        engine: &engine,
        image: name.clone(),
        id: None,
        volume: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("empty.tar");
    std::fs::write(&archive, [0u8; 1024]).unwrap();
    engine
        .command(&["image", "import", archive.to_str().unwrap(), &name])
        .unwrap();
    let labels = intent.labels().map(|(k, v)| format!("{k}={v}"));
    let pending = Pending(RefCell::new(intent.encode().unwrap()));
    // A killed client can leave a create in flight. The first empty listing
    // cannot discharge that registration.
    assert!(engine.retire(&mut intent, &pending).is_err());
    let id = engine
        .command(&[
            "create",
            "--name",
            &name,
            "--network",
            "none",
            "--volume",
            "/data",
            "--label",
            &labels[0],
            "--label",
            &labels[1],
            "--label",
            &labels[2],
            &name,
            "/unused",
        ])
        .unwrap();
    assert!(crate::receipt::valid_id(&id));
    fixture.id = Some(id.clone());
    let actual = engine.instance(&intent, &id).unwrap();
    eprintln!(
        "fixture {name} id={id} anonymous volumes={:?}",
        actual.volumes
    );
    assert_eq!(actual.volumes.len(), 1);
    if interrupted {
        fixture.volume = Some(actual.volumes[0].clone());
        let bound = intent.bind(actual.clone()).unwrap();
        pending
            .change(
                Some(&intent.encode().unwrap()),
                Some(&bound.encode().unwrap()),
            )
            .unwrap();
        intent = bound;
        engine.command(&["rm", &id]).unwrap();
        fixture.id = None;
        engine
            .command(&["volume", "inspect", &actual.volumes[0]])
            .unwrap();
    }
    engine.retire(&mut intent, &pending).unwrap();
    assert_eq!(intent.instance.as_ref(), Some(&actual));
    let filter = format!("name=^{}$", actual.volumes[0]);
    assert_eq!(
        engine
            .command(&["volume", "ls", "--quiet", "--filter", &filter])
            .unwrap(),
        ""
    );
    fixture.volume = None;
    fixture.id = None;
    engine.retire(&mut intent, &pending).unwrap();
    assert_eq!(*pending.0.borrow(), intent.encode().unwrap());
}
