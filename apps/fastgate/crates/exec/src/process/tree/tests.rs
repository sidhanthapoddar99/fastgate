use super::*;

#[cfg(test)]
mod stat_tests {
    use super::*;

    pub(super) fn stat(prefix: &str) -> String {
        format!("{prefix} {}", vec!["0"; 17].join(" "))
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
        let p = parse_stat(stat("123 (a (b) c) S 7 99").as_bytes()).expect("parses");
        assert_eq!((p.parent, p.group, p.zombie), (7, 99, false));
        let zombie = parse_stat(stat("123 (x) Z 1 5").as_bytes()).expect("parses");
        let dead = parse_stat(stat("123 (x) X 1 5").as_bytes()).expect("parses");
        assert!(zombie.zombie && !zombie.dead);
        assert!(dead.dead && !dead.zombie);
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
        let p = |parent| Proc {
            parent,
            group: 0,
            session: 0,
            started: 0,
            zombie: false,
            dead: false,
        };
        let procs = BTreeMap::from([(2, p(1)), (3, p(2)), (4, p(3)), (9, p(8))]);
        assert_eq!(descendants(1, &procs), BTreeSet::from([2, 3, 4]));
    }
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    /// A process folder as `/proc` shows one: its stat, and a stat per thread.
    fn proc_dir(leader: &str, threads: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("temp");
        std::fs::write(
            d.path().join("stat"),
            super::stat_tests::stat(&format!("9 (w) {leader} 1 9")),
        )
        .expect("write");
        for (i, state) in threads.iter().enumerate() {
            let t = d.path().join("task").join(format!("{}", 9 + i));
            std::fs::create_dir_all(&t).expect("mkdir");
            std::fs::write(
                t.join("stat"),
                super::stat_tests::stat(&format!("9 (w) {state} 1 9")),
            )
            .expect("write");
        }
        d
    }

    #[test]
    fn a_leader_that_ended_while_its_threads_run_is_live() {
        let working = proc_dir("Z", &["Z", "R"]);
        assert!(
            !read_proc(working.path())
                .expect("read")
                .expect("there")
                .zombie
        );
        let ended = proc_dir("Z", &["Z"]);
        assert!(
            read_proc(ended.path())
                .expect("read")
                .expect("there")
                .zombie
        );
        let unseen = proc_dir("Z", &[]);
        std::fs::create_dir_all(unseen.path().join("task/10")).expect("mkdir");
        std::fs::write(unseen.path().join("task/10/stat"), "garbage").expect("write");
        assert!(
            read_proc(unseen.path()).is_err(),
            "a thread that cannot be read is no answer"
        );
    }
}

#[cfg(test)]
mod kill_tests {
    use super::*;

    fn proc(parent: i32) -> Proc {
        Proc {
            parent,
            group: parent,
            session: 0,
            started: 0,
            zombie: false,
            dead: false,
        }
    }

    /// Runs `kill_passes` for `passes` passes over the looks `looks` gives, and returns what it
    /// answered and every process it killed.
    fn passes(
        passes: usize,
        looks: &mut dyn FnMut(usize) -> Scan,
    ) -> (Result<bool, String>, Vec<i32>) {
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
