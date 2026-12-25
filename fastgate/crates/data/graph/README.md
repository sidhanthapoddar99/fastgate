# fastgate-graph

Owns the run graph of one project: what each piece of work read, found and made, and which of its outcomes still count. It is a file format of its own with one small set of calls. Nothing outside this crate knows the bytes. `fastgate-cache` writes into it what a run tells, and `fastgate-projects` folds and removes it.

## Public API

| Type or call | What it gives |
|---|---|
| `RunGraph` | the calls, as a trait, so another store can stand behind them. In the tests SQLite does, as the judge |
| `Graph` | the graph in one folder: `open` makes it when there is none, `start_over` puts a spoiled one aside and begins a new one, `is_long` says when a fold is worth it, without opening the graph, `has_outgrown` says when it takes over 100 times the room of the newest result of each target and check, beside four times that of the files of the worktrees in use, and reads no more than those, `size` gives its bytes without opening it, `begin_anew` puts a new one in its place while nobody is at it, which holds only the newest green of each target and check that still counts, and `while_still` keeps every writer out while its folder is moved |
| `add` | writes one `Piece`: names, sets, details, snapshots, starts, ends, reds, withdrawals and worktrees, as one frame that is there as a whole or not at all |
| `Graph::waiting`, `Waiting`, `Piece::waited` | a green that waits for the word of another process, such as that a shared service ended well. It goes over as bytes, and its attempt is stopped meanwhile |
| `open_of` | the attempts of a run that have no end, for a process that outlives the run. It reads every scope |
| `find`, `Work::answers` | what is known of each work, and the proofs that may answer. There are none while another attempt is open in the scope |
| `accept` | whether each chosen proof still answers, all from one moment in which nobody writes |
| `entries`, `detail`, `numbers`, `text` | what a number stands for, and the number of a name |
| `walk`, `worktrees`, `worktree`, `contents`, `difference` | advice: what hangs on what, and what two snapshots have in common. A wrong answer here costs time and never gives a green |
| `fold` | moves the log into the packed files while others read and write |
| `Trouble` | why there is no answer. None of its kinds is a reason to stop a run: without an answer, the work runs |

## What counts

A green counts when its attempt started after the last red of its scope and after the last withdrawal of its name, and when its list of found files is complete. `check.rs` holds that rule once, and `find`, `add`, `accept` and the fold ask it. A green that waited for a word counts from the start of its own attempt too, so a red that came meanwhile refuses it, and so does a graph that was begun anew. An attempt of a process that died is ended as `How::Lost` by whoever finds it, and that counts as a red from then on. It ends as `How::Stopped` only when whoever outlives it knows that it was stopped and had seen no failure.

`add` returns when the piece is on the disk if it holds a failure or a withdrawal (`Piece::must_last`), and everything that was written before it is there too. A start and a green need no sync: a power cut that takes a green costs one more run, and the process of a lost start had told nobody anything.

## Files

| File | What it is |
|---|---|
| `1-<n>.log` | what came since the last fold, one frame for each piece, with check sums that go over the frame before too |
| `1-<n>.pack` | a packed file: tables in blocks of a few kilobytes, each with its own check sum. There is a large one and at times a smaller one on top of it. A large one of 256 MiB stays as it is, and the next one stands on it, so a fold never writes much more than that |
| `1-write`, `1-sync`, `1-fold` | the locks. The system frees one when its holder dies |
| `1-spoiled/` | the last graph that was put aside |

The number in front is the format's. A change of the bytes takes the next number, so an older and a newer fastgate never read each other's files.

## Modules

| Module | Its job |
|---|---|
| `model`, `calls`, `check` | the records, the calls, and the rule for what counts |
| `graph` | one process's view: opening, looking, writing, folding, starting over, and how large it may grow |
| `log` | the log, its marks, its frames and what they say |
| `pack` | the packed files |
| `format` | how numbers, sets and outcomes are written, and the one place that touches the disk |

## Depends on

- `fastgate-base`, for the file lock, the private folder and the flush of a folder.
- `crc32fast`, for the check sum of every frame and block.
- `rustix` (Linux), to ask for many blocks at once when they must come from the disk.
- `rusqlite` and `tempfile`, for the tests only. The default feature `bundled-sqlite` builds SQLite with them, so a crate that uses this one turns the default features off.

## Tests

`src/tests/play` holds the graph against SQLite, by hand and by chance. `src/tests/ends` cuts the power, kills writers, spoils bytes and fills the disk. The disk that loses its power is simulated: a test gets every write and sync, and builds what a disk may hold after any of them. The ignored test `a_story_on_a_disk_that_loses_its_power` does the same on a real file system, for a program that runs it in a virtual machine and cuts the power there.

```sh
cargo test -p fastgate-graph                            # under the repository's memory guard, which AGENTS.md names
FG_GRAPH_SEEDS=all cargo test -p fastgate-graph         # every random play, as a release does
FG_GRAPH_SEEDS=1000 cargo test -p fastgate-graph        # more of them
FG_GRAPH_SEEDS=40..41 cargo test -p fastgate-graph      # one of them again
```

Without the variable a third of the random plays run, because most runs come from an edit in a crate that this one uses. After a change of this crate, play all of them. `FG_GRAPH_SEEDS=all fastgate run data-tests` does the same through fastgate, with a pass of its own.
