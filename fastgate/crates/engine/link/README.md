# fastgate-link

The link between a coordinator and the worker it starts: the worker's sealed report, the live events a worker sends while it runs, and the proof that a worker's parent is the coordinator its plan names. It is the one place that knows how a platform carries them.

## Public API

| Module | What it gives |
|---|---|
| crate root | `Link` (`Native` on Linux: a memfd report and an abstract socket checked by its peer's credentials; `Portable` everywhere: a temporary-file report and an append-only event file per worker in a private folder; `host`, `every`), and the parent proof: `this_process`, `birth_of`, `same_process` and `is_parent` |
| `report` | `Report`, a report sealed with the run's recipe, `handed`, what the coordinator put in it for the worker, and `verify_stdout`, the worker's check of that seal; `Capture`, a report of fixed capacity, and `Taken` |
| `events` | `EventTail`, `EventSink`, `Endpoint`, `Drained` and `LINE_LIMIT`: live event lines from a worker |

The `test-link` feature lets `FG_TEST_LINK=portable` pick the portable link on Linux in `Link::host`, so the portable report and event file run there too, and adds `events::write_raw` for tests. Only test builds turn it on, and a test in `fastgate-exec` fails any shipped build that turns on a `test-…` feature.

## Depends on

- `fastgate-base`, for a process named by its ID and birth, and the run ID that makes an event socket's name unique.
- `serde`, because an event endpoint travels to the worker in its plan.
- `tempfile`, for the portable report and the private folder of event files.
- `rustix` (Unix), for the memfd report, the abstract socket and its peer's credentials, and opening an event file without following a link.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-link`): the parent proof and the report in `src/tests.rs`, the events over both links in `src/events/tests.rs`. A test that needs a second process runs this test binary again.
