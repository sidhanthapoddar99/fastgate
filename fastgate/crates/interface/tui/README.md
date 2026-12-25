# fastgate-tui

Draws fastgate in a terminal: the full-screen live view of the machine status document, and the lines a run prints while it works. It holds no numbers of its own and changes no state.

## Public API

| Item | What it gives |
|---|---|
| `run` (function) | Opens the live view until the person quits, and restores the terminal on every way out, a panic included. Ctrl+Z gives it to the shell until `fg`. A reader thread asks its `Source` for a new document at each second, and logs, setting texts, the theme and the place are read and saved on other threads, so a slow disk never blocks the keys |
| `Source` | The trait the caller implements to hand the view a `Status` document: `first`, which must not wait for a measurement, `status`, `refresh`, and `want_cases`, which says when a page needs the case lists |
| `Actions` | The trait for what the view asks of the program around it: the end of a log file as `LogText`, what a setting does, saving the theme as `fastgate tui theme <name>` does, the projects of this machine and the removal of the chosen ones as `projects::Project` and `projects::Removal`, keeping the place a later view opens at, and whether someone asked the program to stop |
| `Page` | The pages of the side menu, with their titles, their digits and the question each answers. `Page::ALL` holds them in menu order |
| `Scheme`, `Theme` | The colour themes by name, and a palette resolved for this terminal: `detect` for the full view, `inline` for run lines, `exact` for a fixed palette. `detect` gives no colour when `NO_COLOR` is set. A terminal without 24-bit colour gets the nearest 256-colour entries; the `terminal` theme uses the terminal's own 16 |
| `run` (module) | A run's lines in the terminal's own screen: `phase`, `board` and `summary` make the lines from `Said`, `Board`, `Bar`, `Summary`, `Ended`, `Fact`, `Mark` and `Tone`; `Painter` redraws the board in place without raw mode, so Ctrl-C still reaches the run; `ansi` and `plain` turn lines into text; `size` reads the terminal size |
| `settings` | `saved_theme` and `with_theme`: read and edit the text of `tui.toml`, the view's own settings file in the home. The caller reads and writes the file, so the view needs no store. `MAX_BYTES` bounds a read |

## Inside

| Module | Its job |
|---|---|
| `app` | The state, and the one function that takes a message and gives back effects. It does no I/O and reads no clock |
| `pages` | One folder per page, each a `PageModel`: rows, sort values, key numbers, detail, what Enter and `c` do. A page never draws on the screen itself |
| `model` | The sums and names that more than one page needs |
| `say` | The sentences that more than one page says: a cause, a moment, what a run waits for, how its time stands to the usual one |
| `came` | Knows the large parts of a document again in the next one, so the view copies, cleans and hides rows of a part only when it is a new read |
| `clean` | Takes colour codes and control characters out of logs and out of the document's causes and test names |
| `widgets` | Bars, strips, labels and cut lines, the same on every page |
| `shell` | The frame around every page: the bars, the table, the help, the list of projects and the keys |
| `events`, `screen` | The threads and the terminal, the only parts that do I/O |

## Depends on

- `fastgate-status`, because every page draws the `Status` document that `fastgate status --machine` prints, so the view cannot disagree with it.
- `fastgate-base`, for the clock, the colour variables of the environment and the byte formatter.
- `ratatui`, for the terminal backend, the layout and the widgets.
- `toml_edit`, to change the theme in `tui.toml` and keep the rest of the file as it was written.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-tui`). `src/testing/` holds a made-up day of five projects and a stage that plays the view without a terminal: `press("2 down enter")`, then the screen as text. Screens are compared with the committed ones in `tests/screens/`, and every page is drawn at six sizes in each theme. They are text only, so `colours.txt` there holds a sum of the styles of each page. `src/run/tests.rs` does the same for run lines at 80 and 120 columns against `tests/run-screens.txt`. After a deliberate change to a screen, run with `FASTGATE_WRITE_SCREENS=1` to write the file again, and read its diff before you commit it.

Run them with `fastgate run tui` from the repo root, or by hand from `fastgate` with `cargo test -p fastgate-tui` under the repository's memory guard, which `AGENTS.md` names.
