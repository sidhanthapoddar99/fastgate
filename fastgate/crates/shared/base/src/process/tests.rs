use super::*;

#[test]
fn the_process_above_is_this_ones_parent() {
    let (above, _) = ancestors();
    let nearest = above.first().expect("a parent");
    assert_eq!(Some(nearest.pid), Identity::parent_pid().expect("read"));
    assert!(!nearest.program.is_empty());
}

#[test]
fn a_program_kept_by_its_version_has_the_name_of_its_folder() {
    let name = |path: &str| program_name(std::path::Path::new(path));
    assert_eq!(
        name("/u/share/claude/versions/2.1.346").as_deref(),
        Some("claude")
    );
    assert_eq!(name("/bin/zsh").as_deref(), Some("zsh"));
}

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
    fn this_process_is_alive_and_its_parent_was_not_born_after_it() {
        let me = Identity::this().expect("itself");
        assert_eq!(me.pid, std::process::id());
        assert_eq!(me.alive(), Alive::Yes);
        let parent = Identity::parent().expect("read").expect("a live parent");
        assert_eq!(me.birth.before(&parent.birth), Some(false));
    }

    /// Where the orphan probe writes its answers, when this test binary runs as that probe.
    const ORPHAN_PROBE: &str = "FG_TEST_ORPHAN_PROBE";

    #[test]
    fn a_parent_that_died_is_not_the_parent_even_after_a_reaper_adopts_the_child() {
        if let Some(dir) = std::env::var_os(ORPHAN_PROBE) {
            return orphan_probe(std::path::Path::new(&dir));
        }
        let dir = tempfile::tempdir().expect("answers folder");
        // The shell starts this binary as the probe in the background, then waits for its stdin to
        // close and exits, so the probe outlives the parent it recorded.
        let mut shell = std::process::Command::new("sh")
            .args(["-c", "\"$0\" --exact \"$1\" >/dev/null 2>&1 & read -r _"])
            .arg(std::env::current_exe().expect("this test binary"))
            .arg("process::tests::linux::a_parent_that_died_is_not_the_parent_even_after_a_reaper_adopts_the_child")
            .env(ORPHAN_PROBE, dir.path())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        let recorded = await_file(&dir.path().join("recorded"));
        assert_eq!(
            recorded,
            shell.id().to_string(),
            "the probe recorded its shell"
        );
        drop(shell.stdin.take());
        shell.wait().expect("the shell exits");
        assert_eq!(await_file(&dir.path().join("after")), "none");
    }

    fn orphan_probe(dir: &std::path::Path) {
        let parent = Identity::parent().expect("read").expect("the shell runs");
        std::fs::write(dir.join("recorded"), parent.pid.to_string()).expect("answer");
        let end = Instant::now() + Duration::from_secs(20);
        while rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get() as u32)
            == Some(parent.pid)
        {
            assert!(Instant::now() < end, "the shell never exited");
            std::thread::sleep(Duration::from_millis(10));
        }
        let after = match Identity::parent().expect("read") {
            None => "none".to_owned(),
            Some(other) => other.pid.to_string(),
        };
        std::fs::write(dir.join("after"), after).expect("answer");
    }

    fn await_file(path: &std::path::Path) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && !text.is_empty()
            {
                return text;
            }
            assert!(Instant::now() < end, "{} never came", path.display());
            std::thread::sleep(Duration::from_millis(10));
        }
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

/// A child that exited but is not yet reaped still holds its ID, and is still named by the birth it
/// had while it ran, so its parent can name a command that ended before it was first read.
#[cfg(target_os = "linux")]
#[test]
fn an_exited_child_not_yet_reaped_keeps_its_identity() {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    use std::process::{Command, Stdio};
    let mut child = crate::launch::spawn(
        Command::new("sh")
            .args(["-c", "read _; exit 0"])
            .stdin(Stdio::piped()),
    )
    .expect("started");
    let live = Identity::of(child.id()).expect("read").expect("it runs");
    drop(child.stdin.take());
    let id = WaitId::Pid(Pid::from_child(&child));
    waitid(id, WaitIdOptions::EXITED | WaitIdOptions::NOWAIT)
        .expect("waited")
        .expect("exited");
    let exited = Identity::of(child.id());
    assert!(child.wait().expect("reaped").success());
    assert_eq!(exited.expect("read").as_ref(), Some(&live));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn off_linux_no_boot_is_ever_called_different() {
    let token = BootToken::new("00000000-0000-0000-0000-000000000000");
    assert_eq!(same_boot(&token), None);
    let me = Identity::this().expect("itself");
    assert_eq!(me.alive(), Alive::Yes);
}

#[test]
fn a_boot_counter_names_its_boot_and_no_other() {
    assert_eq!(counted_boot(41), "boot-41");
    assert_ne!(counted_boot(41), counted_boot(42));
    assert!(
        !counted_boot(u32::MAX).contains(' '),
        "an ack's owner line splits on spaces"
    );
}

#[test]
fn a_boot_session_uuid_is_the_token_in_one_case() {
    let upper = "6E70DCF0-BFBC-4531-9772-4A4A45BC071A";
    let token = session_boot(upper).expect("a UUID");
    assert_eq!(token, "6e70dcf0-bfbc-4531-9772-4a4a45bc071a");
    assert_eq!(session_boot(&format!("{upper}\n")), Some(token.clone()));
    assert_eq!(session_boot(&token), Some(token));
}

#[test]
fn a_value_that_is_no_boot_session_uuid_names_no_boot() {
    for raw in [
        "",
        "  ",
        "00000000-0000-0000-0000-000000000000",
        "6E70DCF0BFBC45319772-4A4A45BC071A--",
        "6E70DCF0-BFBC-4531-9772-4A4A45BC071",
        "6E70DCF0-BFBC-4531-9772-4A4A45BC071AB",
        "boot-41",
        "1765000000",
    ] {
        assert_eq!(session_boot(raw), None, "{raw:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_boot_token_is_the_boot_session_uuid_and_holds_still() {
    let first = boot_id().expect("the boot session UUID");
    let shown = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .output()
        .expect("sysctl runs");
    let shown = String::from_utf8_lossy(&shown.stdout)
        .trim()
        .to_ascii_lowercase();
    assert_eq!(first, shown);
    assert_eq!(boot_id().expect("read again"), first);
    println!("measured: boot-id: {first}");
}

#[cfg(target_os = "linux")]
#[test]
fn the_boot_token_is_the_kernels_boot_id() {
    assert_eq!(
        boot_id().expect("a boot token"),
        super::linux::boot_id().expect("the kernel's boot ID")
    );
}

#[cfg(windows)]
#[test]
fn the_boot_token_is_the_session_managers_counter_and_holds_still() {
    let first = boot_id().expect("the boot counter");
    let counter = first.strip_prefix("boot-").expect("a counted boot");
    assert!(counter.parse::<u32>().is_ok(), "{first}");
    assert_eq!(boot_id().expect("read again"), first);
    println!("measured: boot-id: {first}");
}

#[test]
fn a_boot_id_has_a_uuids_shape() {
    assert!(is_uuid("0f3c2a1e-9b8d-4c7e-a6f5-0123456789ab"));
    for bad in [
        "0f3c2a1e-9b8d-4c7e-a6f5-0123456789a",
        "0f3c2a1e99b8d-4c7e-a6f5-0123456789ab",
        "0f3c2a1e-9b8d-4c7e-a6f5-0123456789ag",
        "------------------------------------",
    ] {
        assert!(!is_uuid(bad), "{bad}");
    }
}
