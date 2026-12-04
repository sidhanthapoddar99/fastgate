use super::*;

#[test]
fn a_warm_terminal_answer_checks_device_identity_on_both_passes() {
    let devices = Root::pin(Path::new("/dev")).unwrap();
    let tty = Path::new("tty");
    let tty_stamp = devices.stat(tty).unwrap();
    let ask = Ask::CONTROLLING_TERMINAL_DEVICE;
    let sample = Coarse::from_nanos(i64::MAX);
    let mut answer = Observation::read(&devices, tty, ask, Ok(tty_stamp), sample).unwrap();
    answer.confirm(&devices, tty, ask, Ok(tty_stamp)).unwrap();
    let Answer::Present(object) = answer.answer(ask).unwrap() else {
        panic!("the selector is present");
    };
    assert!(object.controlling_terminal_device);

    let null = Path::new("null");
    let null_stamp = devices.stat(null).unwrap();
    assert_eq!(null_stamp.kind(), tty_stamp.kind());
    assert!(matches!(
        Observation::read(&devices, null, ask, Ok(null_stamp), sample),
        Err(Failure::TerminalDevice)
    ));
    answer.presence = Presence::Present(null_stamp);
    assert!(matches!(
        answer.confirm(&devices, null, ask, Ok(null_stamp)),
        Err(Failure::TerminalDevice)
    ));
}

#[test]
fn the_two_passes_ignore_device_times_but_bind_the_number_and_access() {
    let devices = Root::pin(Path::new("/dev")).unwrap();
    for (name, ask) in [
        (
            "tty",
            Ask::CONTROLLING_TERMINAL_DEVICE | Ask::access(fastgate_tree::AccessMode::READ),
        ),
        (
            "null",
            Ask::READ | Ask::access(fastgate_tree::AccessMode::READ),
        ),
    ] {
        let path = Path::new(name);
        let stamp = devices.stat(path).unwrap();
        let mut before = stamp.to_bytes();
        before[40..48].copy_from_slice(&37_i64.to_le_bytes());
        before[48..56].copy_from_slice(&58_i64.to_le_bytes());
        let before = Stamp::from_bytes(&before).unwrap();
        let mut answer =
            Observation::read(&devices, path, ask, Ok(before), Coarse::from_nanos(0)).unwrap();
        answer.confirm(&devices, path, ask, Ok(stamp)).unwrap();

        let mut changed_device = stamp.to_bytes();
        changed_device[72..76].copy_from_slice(&9_u32.to_le_bytes());
        let wrong = Stamp::from_bytes(&changed_device).unwrap();
        assert!(matches!(
            answer.confirm(&devices, path, ask, Ok(wrong)),
            Err(Failure::Moved)
        ));
    }
}
