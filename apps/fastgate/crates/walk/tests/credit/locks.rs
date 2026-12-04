use super::*;

fn locked_input(path: &Path, call: &'static str, flags: &str) -> Question {
    let mut lock = question(1, path, Act::Change, call);
    lock.base = Base::Descriptor(path.to_owned());
    lock.path.clear();
    lock.flags = flags.into();
    lock
}

#[test]
fn a_verified_advisory_lock_credits_the_input_bytes() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let path = root.join("Cargo.lock");
    std::fs::write(&path, b"dependencies").unwrap();
    let mut memo = Memo::new();
    before(root, "Cargo.lock", &mut memo);
    let start = started(root);
    let roots = Roots::new(root).unwrap();
    for (call, flags) in [("flock", ""), ("fcntl", "F_SETLKW")] {
        let lock = locked_input(&path, call, flags);
        let evidence = log(root, vec![lock]).with_verified_cargo_calls(vec![(1, 1)]);
        let walked = walk(&[evidence], &roots, CERTIFIED).unwrap();
        let label = Label::new(Root::Checkout, b"Cargo.lock").unwrap();
        let id = walked.shape().find(&label).expect("lock file is an input");
        assert!(walked.shape().ask(id).contains(Ask::READ));
        let credit = walked
            .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
            .unwrap();
        assert!(matches!(credit, Credit::Credited { .. }), "{credit:?}");
    }
}

#[test]
fn an_unverified_flock_still_refuses_an_ordinary_input() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let path = root.join("Cargo.lock");
    std::fs::write(&path, b"dependencies").unwrap();
    let evidence = log(root, vec![locked_input(&path, "flock", "")]);
    assert!(matches!(
        walk(&[evidence], &Roots::new(root).unwrap(), CERTIFIED),
        Err(fastgate_walk::Refusal::Changed { call: "flock", .. })
    ));
}
