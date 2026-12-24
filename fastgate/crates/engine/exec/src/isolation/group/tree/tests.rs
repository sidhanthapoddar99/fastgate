use super::*;

#[cfg(test)]
mod stat_tests {
    use super::*;

    fn stat(prefix: &str) -> String {
        format!("{prefix} {}", vec!["0"; 17].join(" "))
    }

    pub(super) fn proc(parent: u32) -> Task {
        Task::parse(stat(&format!("1 (x) S {parent} {parent}")).as_bytes()).expect("parses")
    }

    fn read_stat(path: &std::path::Path) -> Result<Option<Task>, String> {
        Task::read(path, |path| std::fs::read(path))
    }

    #[test]
    fn a_non_utf8_command_name_does_not_hide_process_identity() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("stat");
        let mut line = stat("123 (x) S 7 99").into_bytes();
        line[5] = 0xff;
        std::fs::write(&path, line).expect("stat");
        let process = read_stat(&path).expect("decodable fields").expect("live");
        assert_eq!((process.parent, process.group), (7, 99));
    }

    #[test]
    fn a_stat_line_with_spaces_and_parens_in_its_name_parses() {
        let p = Task::parse(stat("123 (a (b) c) S 7 99").as_bytes()).expect("parses");
        assert_eq!((p.parent, p.group, p.zombie), (7, 99, false));
        let zombie = Task::parse(stat("123 (x) Z 1 5").as_bytes()).expect("parses");
        let dead = Task::parse(stat("123 (x) X 1 5").as_bytes()).expect("parses");
        assert!(zombie.zombie && !zombie.dead);
        assert!(dead.dead && !dead.runs() && !zombie.runs() && p.runs());
    }

    #[test]
    fn a_stat_that_cannot_be_read_is_an_error_and_one_that_is_gone_is_not() {
        let dir = tempfile::tempdir().expect("temp");
        let bad = dir.path().join("stat");
        std::fs::write(&bad, "garbage").expect("write");
        assert!(read_stat(&bad).is_err(), "an unreadable stat is no answer");
        assert!(
            read_stat(dir.path()).is_err(),
            "a stat that is a folder is no answer"
        );
        assert_eq!(
            read_stat(&dir.path().join("gone")).map(|p| p.is_none()),
            Ok(true)
        );
    }

    #[test]
    fn descendants_follow_every_generation() {
        let procs = BTreeMap::from([(2, proc(1)), (3, proc(2)), (4, proc(3)), (9, proc(8))]);
        assert_eq!(descendants(1, &procs), BTreeSet::from([2, 3, 4]));
    }

    #[test]
    fn a_look_names_a_parent_before_a_child_with_a_lower_id() {
        let scan = Scan {
            own: 1,
            procs: BTreeMap::from([(2, proc(9)), (3, proc(2)), (4, proc(1)), (9, proc(1))]),
            errors: Vec::new(),
        };
        assert_eq!(Look::at(&scan, || false).live, [4, 9, 2, 3]);
    }

    /// Process 5 started after the look, and 8 ended before the list of who is there was made.
    #[test]
    fn a_signal_goes_to_a_parent_first_and_then_to_whom_the_look_missed() {
        let look = Look {
            live: vec![4, 9, 2, 8, 3],
            ended: BTreeSet::new(),
            whole: true,
        };
        let found = BTreeSet::from([2, 3, 4, 5, 9]);
        assert_eq!(look.parents_first(found), [4, 9, 2, 3, 5]);
    }

    /// A chain of 2,000 below process 1. The table is read and indexed, and then time runs out
    /// ten steps into the walk.
    #[test]
    fn a_look_whose_time_runs_out_while_it_walks_the_tree_is_not_whole() {
        const CHAIN: u32 = 2_000;
        let scan = Scan {
            own: 1,
            procs: (2..CHAIN + 2).map(|pid| (pid, proc(pid - 1))).collect(),
            errors: Vec::new(),
        };
        let asked = std::cell::Cell::new(0);
        let after = |limit: u32| {
            asked.set(0);
            Look::at(&scan, || {
                asked.set(asked.get() + 1);
                asked.get() > limit
            })
        };
        let cut = after(CHAIN + 10);
        assert_eq!((cut.live.len(), cut.whole), (10, false));
        let whole = after(u32::MAX);
        assert_eq!((whole.live.len(), whole.whole), (CHAIN as usize, true));
        assert_eq!(asked.get(), 2 * CHAIN, "each process is visited twice");
    }
}

#[cfg(test)]
mod kill_tests {
    use super::stat_tests::proc;
    use super::*;

    /// Runs `kill_passes` for `passes` passes over the looks `looks` gives, and returns what it
    /// answered and every process it killed.
    fn passes(
        passes: usize,
        looks: &mut dyn FnMut(usize) -> Scan,
    ) -> (Result<bool, String>, Vec<u32>) {
        let mut killed = Vec::new();
        let mut n = 0;
        let answer = kill_passes(
            &mut || {
                n += 1;
                looks(n)
            },
            &mut |process| {
                killed.push(process.pid);
                Ok(())
            },
            &mut |pass| (0..passes).any(|_| pass()),
        );
        (answer, killed)
    }

    #[test]
    fn a_look_that_reads_part_of_the_table_still_kills_what_it_found_and_goes_on() {
        let (answer, killed) = passes(3, &mut |_| Scan {
            own: 1,
            procs: BTreeMap::from([(2, proc(1)), (3, proc(2))]),
            errors: vec!["/proc/9/stat could not be read".into()],
        });
        assert!(answer.is_err(), "a partial look proves nothing ended");
        assert_eq!(killed, [2, 3, 2, 3, 2, 3], "every pass kills what it found");
    }

    #[test]
    fn a_whole_look_that_finds_none_left_ends_the_passes() {
        let (answer, killed) = passes(5, &mut |n| Scan {
            own: 1,
            procs: if n == 1 {
                BTreeMap::from([(2, proc(1))])
            } else {
                BTreeMap::new()
            },
            errors: if n == 2 {
                vec!["a look that failed".into()]
            } else {
                Vec::new()
            },
        });
        assert_eq!(answer, Err("a look that failed".into()));
        assert_eq!(killed, [2]);
    }
}

#[test]
fn a_live_group_without_its_leader_keeps_the_recovery_record() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut leader = Command::new("sh")
        .args([
            "-c",
            "read ready; sleep 60 </dev/null >/dev/null 2>&1 & echo $!",
        ])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("group leader");
    let pid = leader.id() as i32;
    let (group, start) = group_start(pid).expect("read group").expect("leader");
    leader
        .stdin
        .take()
        .expect("ack pipe")
        .write_all(b"go\n")
        .expect("release leader");
    let mut text = String::new();
    leader
        .stdout
        .take()
        .expect("pid pipe")
        .read_to_string(&mut text)
        .expect("read pid");
    let member: i32 = text.trim().parse().expect("live member");
    assert!(leader.wait().expect("retire leader").success());
    let seen = recover_group(pid, group, start);
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(member),
        nix::sys::signal::Signal::SIGKILL,
    );
    assert!(
        seen.expect_err("must preserve the record")
            .contains("still has members")
    );
}
