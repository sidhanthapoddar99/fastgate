# fastgate-projects

Says what fastgate keeps of each project on this machine, and removes it. The list, the preview of a removal, the removal and the daily one of old temporary projects are made of the same parts, so what a preview shows is what goes. A project's own folder is never touched.

## Public API

| Type or function | What it gives |
|---|---|
| `read`, `Project` | every project with its runs, its last run, whether it is active, temporary or gone, and whether a removal of it was stopped. `Project::measure` adds its `Bytes`, which walks its folders in the home |
| `temporary` | the IDs of the projects that lie only in temporary folders. It asks neither the queue nor for sizes, so the live view can read it again and again |
| `Choice`, `Filter`, `Chosen`, `Kept` | which projects a removal is about, by name, by filter or by the IDs a person chose from a list, and which ones stay and why |
| `Removal`, `Removed`, `Stopped` | the one removal that runs in a home: `finish_stopped` finishes earlier ones, `remove` takes one project out. Both can be given a moment to stop at |
| `sweep`, `Swept` | removes the temporary projects whose last run is more than seven days old, and the run graphs that nobody needs, and begins a graph anew that has outgrown its results, until a moment. The CLI calls it in its one look a day |
| `fold_graphs` | folds the long logs of a project's run graphs after an answer |

## Rules

- A removal first asks the store whether this build can take a project out of it (`fastgate_analytics::projects::removable`). When it can not, such as after a newer fastgate added a table, nothing is moved and the project stays whole.
- A removal moves the project's folders into `removed/<id>/` in the home, takes its rows out of the store in short writes, and deletes the moved folders last. As long as `removed/<id>/` is there, the removal has not ended, and the next one finishes it.
- A removal takes what was there when it began, which is when `removed/<id>/.project-id` was changed last. One that is finished later deletes what it had moved and the rows up to that moment, and moves nothing. Rows that say no time stay when a newer run was kept (`fastgate_analytics::projects::Age`).
- `removed/<id>/` must be a folder. A link there is an error, and nothing is deleted. An area of the home can lie on another disk. There a folder is renamed to `.removed-<name>-<n>` beside itself first, because a deletion that is stopped halfway could keep a pass and lose the failure that cancels it. `removed/<id>/` stands for it as well.
- A run graph belongs to the project that its note names, and a project has one for each repository and place in it. A graph goes by itself after 90 days without use, and after seven days when its repository is gone or its note cannot be read. It is renamed to `.removed-<name>-<n>` before it is deleted, so that no run opens a half of it, and only while no run writes into it, so that no failure is lost.
- A project is in use while the queue has a run or a kept service of it, or a run that left its start in the logs is alive.
- A project is temporary, or gone, only when the place of every checkout and of its repository is known. The folders for temporary files are fixed on Unix, and a checkout that is still there must lie in one by its real path too.
- `holds.rs` says for every entry of the home how it belongs to projects, and `fastgate_analytics::projects::TABLES` says it for every table. A new entry does not compile, and a new table fails a test, until it is said there.

## Depends on

- `fastgate-analytics`, for the store and its list of tables.
- `fastgate-store`, for the home, the project IDs and what a run leaves at its start.
- `fastgate-graph`, to move a graph's folder only while nobody writes into it.
- `fastgate-queue`, for the runs and services that are alive, and where it keeps what runs measured.
- `fastgate-vulnerabilities`, whose own database notes each checkout.
- `fastgate-base` and `fastgate-diag`.

## Tests

`src/tests/` removes one of two projects that lie side by side and compares every file and row of the other (`cargo test -p fastgate-projects`). The CLI's `commands::projects` tests run the command and the daily removal.
