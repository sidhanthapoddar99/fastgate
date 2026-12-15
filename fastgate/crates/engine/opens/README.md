# fastgate-opens

Records which files a test opens, so fastgate can skip the test while all of them are as they were.

## How it works

`Recorder::start` makes a recorder. `Recorder::spawn` starts a program under it, and `Recorder::take` gives an `Opened` after the program and all that it started have ended: each path with what was there. `Seen::There` is a file or folder that was there, `Seen::Missing` is a path where nothing was, and `Seen::Names` is a folder whose names the program could list.

A record may name too much, because that only makes a test run again. It must never name too little, because then a test is skipped that has to run. So whatever the recorder cannot follow makes the whole record unsure, with the reason in `Opened::unsure`, and the test runs every time. That is so for a test that writes into the checkout, uses the network, talks to another program through a socket, opens files through `io_uring`, or reads what another test left in the run's temporary folder.

| System | How it records | State |
|---|---|---|
| Linux, x86-64 and ARM64 | A seccomp filter makes the kernel ask fastgate before each call that names a path. It needs Linux 5.5, and no rights, module or service. It sees static programs, child processes and a process that is killed. | works |
| macOS | | not yet: every test runs |
| Windows | | not yet: every test runs |

Each system may have a way of its own. The record has the same form on all of them, so nothing outside this crate knows the system. A system without a recorder says so in `available`. A Linux kernel or container that refuses the filter makes `Recorder::start` fail, and fastgate then runs every test.

This is the only crate that may hold `unsafe` code, and it holds it in `src/linux/kernel.rs` alone. Each block there says why it is sound.

## Which languages have it

| Language | Skips single tests | Why |
|---|---|---|
| Rust | yes | fastgate starts each case in a process of its own, so a record belongs to one case. |
| Go | no | Go keeps its own record of the files that a package's tests open, and answers an unchanged package itself. |
| Vitest, Jest | no | Many test files share one process, so this recorder cannot tell which of them opened a file. |
| Python | no | pytest runs many tests in one process, and a test can depend on what an earlier one left in memory. |
| Other runners | no | fastgate starts the tool once for the whole target, so it can only reuse the whole target. |

A Rust target whose cases share a test database has no records, because no file shows the state of the database.

## What the next run does with a record

`fastgate-cache` stores what stood at each path, in `ordinary/cases.rs`, and says what stands there now, in `files/state.rs`. A file that Git lists counts by its content, and any other file by its size, times and inode. `fastgate-run` decides in `records.rs`: a case keeps its result while its test program is the same file, its environment and toolchain are the same, and every path still has its state. A case that fails under the recorder runs again without it, and that run decides.

## Depends on

libc on Linux, for the kernel's types and numbers. It depends on no other fastgate crate, because the process that records is a small helper.

## Tests

`cargo test -p fastgate-opens` runs real programs under the recorder. The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/rust_opened.rs`.
