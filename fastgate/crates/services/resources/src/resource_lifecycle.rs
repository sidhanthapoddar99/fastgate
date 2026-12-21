use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Fake {
    actions: RefCell<Vec<String>>,
    records: RefCell<Vec<String>>,
    fail: &'static str,
    stuck: &'static str,
}

impl Journal for Fake {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        let mut rows = self.records.borrow_mut();
        if let Some(old) = old {
            let pos = rows.iter().position(|s| s == old).unwrap();
            rows.remove(pos);
        }
        if let Some(new) = new {
            rows.push(new.to_owned());
        }
        Ok(())
    }
}

impl Runtime for Fake {
    fn create(&self, entry: &mut Entry) -> Result<Instance, String> {
        assert!(self.records.borrow().contains(&entry.encode()?));
        self.actions
            .borrow_mut()
            .push(format!("create {}", entry.name));
        if self.fail == entry.name {
            return Err("create failed".into());
        }
        Ok(Instance {
            id: "a".repeat(64),
            volumes: vec![],
        })
    }

    fn start(&self, entry: &Entry) -> Result<u16, String> {
        assert!(entry.instance.is_some());
        assert!(self.records.borrow().contains(&entry.encode()?));
        self.actions
            .borrow_mut()
            .push(format!("start {}", entry.name));
        Ok(1234)
    }

    fn retire(&self, entry: &mut Entry, _: &dyn Journal) -> Result<(), String> {
        self.actions
            .borrow_mut()
            .push(format!("retire {}", entry.name));
        if self.stuck == entry.name {
            return Err("uncertain removal".into());
        }
        Ok(())
    }
}

fn acquire<'a>(fake: &'a Fake) -> Result<Bundle<'a>, String> {
    let owner = Owner::new("home", "engine", "run-1", 7);
    Bundle::acquire(
        &owner,
        fake,
        fake,
        &["zoo".into(), "api".into()],
        1024,
        || false,
    )
}

#[test]
fn second_create_failure_unwinds_in_reverse_without_exposing_a_partial_bundle() {
    let fake = Fake {
        fail: "zoo",
        ..Fake::default()
    };
    assert!(acquire(&fake).is_err());
    assert_eq!(
        *fake.actions.borrow(),
        [
            "create api",
            "start api",
            "create zoo",
            "retire zoo",
            "retire api"
        ]
    );
    assert!(fake.records.borrow().is_empty());
}

#[test]
fn keep_the_charge_and_both_errors_when_rollback_is_uncertain() {
    let fake = Fake {
        fail: "zoo",
        stuck: "api",
        ..Fake::default()
    };
    let why = acquire(&fake).err().unwrap();
    assert!(
        why.contains("create failed") && why.contains("uncertain removal"),
        "{why}"
    );
    assert_eq!(fake.records.borrow().len(), 1);
}

#[test]
fn cancellation_and_a_live_borrower_keep_bindings_private() {
    let fake = Fake::default();
    let owner = Owner::new("home", "engine", "run-1", 7);
    let cancelled = || fake.actions.borrow().len() == 1;
    assert!(Bundle::acquire(&owner, &fake, &fake, &["api".into()], 1024, cancelled).is_err());
    assert_eq!(*fake.actions.borrow(), ["create api", "retire api"]);
    assert!(fake.records.borrow().is_empty());
    let lease = acquire(&fake).unwrap();
    assert_eq!(lease.ports()["api"], 1234);
    assert!(lease.close(false).is_err());
    assert_eq!(fake.records.borrow().len(), 2);
}

#[test]
fn two_borrowers_have_distinct_labels_and_only_release_their_own() {
    let fake = Fake::default();
    let a = acquire(&fake).unwrap();
    let b = acquire(&fake).unwrap();
    assert_ne!(a.held[0].token, b.held[0].token);
    a.close(true).unwrap();
    assert_eq!(fake.records.borrow().len(), 2);
    b.close(true).unwrap();
    assert!(fake.records.borrow().is_empty());
}

#[test]
fn a_reused_name_with_a_foreign_label_is_never_removed() {
    let owner = Owner::new("home", "engine", "run-1", 7);
    let entry = owner.intent("api", 1024);
    let id = "a".repeat(64);
    let inspect = format!("{id}\t{{\"fastgate.lease\":\"other\"}}\t[]");
    assert!(crate::cleanup::owned(&entry, &id, &inspect).is_err());
}

#[test]
fn ready_only_accepts_a_loopback_mapping_and_http_success() {
    use crate::container::{mapped, successful};
    let ports = r#"{"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"12345"}]}"#;
    assert_eq!(mapped(ports, 80).unwrap(), 12345);
    assert!(mapped(&ports.replace("127.0.0.1", "0.0.0.0"), 80).is_err());
    assert!(mapped(ports, 81).is_err());
    assert!(successful("HTTP/1.1 204 No Content\r\n"));
    for line in [
        "HTTP/1.1 302 Found\r\n",
        "HTTP/1.1 500 No\r\n",
        "200 ok",
        "HTTP/1.0 20",
    ] {
        assert!(!successful(line));
    }
}

#[test]
fn warm_copy_receipt_cannot_be_reclassified_or_moved_to_another_service() {
    let owner = Owner::new("home", "command", "run", 7);
    let mut entry = owner.intent("store", 1024);
    let id = "a".repeat(64);
    let mut service = Owner::new("home", "generation/1", &id, 8).intent("store", 1024);
    service.stop = Some(Stop {
        folder: (1, 2),
        data: (1, 3),
        order: 0,
        runner_memory: 8 << 30,
        cleanup_scope: None,
        retried: false,
        phase: Phase::Ready {
            digest: "f".repeat(64),
        },
    });
    assert_eq!(
        service.stop.as_ref().unwrap().recovery_memory(true),
        256 << 20
    );
    entry.pin = Some(Pin::for_service(&service).unwrap());
    let encoded = entry.encode().unwrap();
    let prefix = Entry::home_prefix("home");
    let pool = format!("{prefix}copy/{id}/");
    assert!(encoded.starts_with(&service.copy_prefix()));
    assert_eq!(service.copy_prefix(), format!("{pool}{}/", service.token));
    let read = |text: &str| Entry::decode(text, "home", "run", 7);
    assert!(read(&encoded).unwrap().is_some());
    assert!(read(&encoded.replacen(service.token.as_str(), "different", 1)).is_err());
    assert!(read(&encoded.replacen(&pool, &prefix, 1)).is_err());
    assert!(read(&encoded.replacen(&id, &"b".repeat(64), 1)).is_err());
}
