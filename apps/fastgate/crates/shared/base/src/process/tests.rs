use super::*;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::time::Duration;

    fn ticks(identity: &Identity) -> u64 {
        match identity.birth {
            Birth::LinuxTicks { ticks, .. } => ticks,
            ref other => panic!("not a Linux birth: {other:?}"),
        }
    }

    #[test]
    fn this_process_is_alive_and_its_parent_was_born_first() {
        let me = Identity::this().expect("itself");
        assert_eq!(me.pid, std::process::id());
        assert_eq!(me.alive(), Alive::Yes);
        let parent = Identity::parent().expect("read").expect("a live parent");
        assert_eq!(parent.birth.before(&me.birth), Some(true));
    }

    #[test]
    fn a_process_that_exited_is_not_alive() {
        let mut child = std::process::Command::new("true").spawn().expect("true");
        let identity = Identity::of(child.id()).expect("read").expect("running");
        child.wait().expect("reaped");
        assert_eq!(identity.alive(), Alive::No);
        assert_eq!(Identity::of(i32::MAX as u32).expect("read"), None);
    }

    #[test]
    fn the_same_id_with_another_birth_is_not_alive() {
        let me = Identity::this().expect("itself");
        let Birth::LinuxTicks { boot, .. } = me.birth.clone() else {
            unreachable!()
        };
        let reused = Identity {
            pid: me.pid,
            birth: Birth::LinuxTicks {
                ticks: ticks(&me) + 1,
                boot,
            },
        };
        assert_eq!(reused.alive(), Alive::No);
    }

    #[test]
    fn a_birth_on_another_boot_is_not_alive() {
        let me = Identity::this().expect("itself");
        let elsewhere = Identity {
            pid: me.pid,
            birth: Birth::LinuxTicks {
                ticks: ticks(&me),
                boot: BootToken::new("00000000-0000-0000-0000-000000000000"),
            },
        };
        assert_eq!(elsewhere.alive(), Alive::No);
        assert_eq!(
            elsewhere.birth.before(&me.birth),
            None,
            "ticks from two boots cannot be ordered"
        );
    }

    #[test]
    fn an_exit_waiter_wakes_when_its_process_exits() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let identity = Identity::of(child.id()).expect("read").expect("running");
        let waiter = ExitWaiter::new(&identity).expect("pinned");
        let soon = Instant::now() + Duration::from_millis(50);
        assert!(!waiter.wait(soon).expect("waited"), "still running");
        child.kill().expect("killed");
        let later = Instant::now() + Duration::from_secs(10);
        assert!(waiter.wait(later).expect("waited"));
        child.wait().expect("reaped");
        let gone = ExitWaiter::new(&identity).expect("gone");
        assert!(gone.wait(Instant::now()).expect("answers at once"));
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn off_linux_no_boot_is_ever_called_different() {
    let token = BootToken::new("00000000-0000-0000-0000-000000000000");
    assert_eq!(same_boot(&token), None);
    let me = Identity::this().expect("itself");
    assert_eq!(me.alive(), Alive::Yes);
}
