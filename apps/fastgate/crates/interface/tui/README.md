# fastgate-tui

Draws fastgate in a terminal: the full-screen live view of the machine status document, and the lines a run prints while it works. It holds no numbers of its own and changes no state.

## Public API

| Item | What it gives |
|---|---|
| `run` (function) | Opens the live view until the person quits, and restores the terminal on every way out, a panic included. A reader thread asks its `Source` for a new document about once a second, so a slow read never blocks the keys |
| `Source` | The trait the caller implements to hand the view a `Status` document: `status`, `refresh`, and `want_cases`, which says when a page needs the case lists |
| `Actions` | The trait for the two things the view asks of the program around it: the end of a log file, and saving the theme as `fastgate tui theme <name>` does |
| `App` | The view's own state: the page, the selection, the theme, the overlay, the project filter and the history search |
| `Page` | The nine pages in menu order (`Now`, `Queue`, `Machine`, `History`, `Timings`, `Analytics`, `Config`, `Remote`, `Settings`), with each one's title, blurb, hotkey and draw function |
| `Scheme`, `Theme` | The colour themes by name, and a palette resolved for this terminal: `detect` for the full view, `inline` for run lines, `exact` for a fixed palette. A terminal without 24-bit colour gets the nearest 256-colour entries; the `terminal` theme uses the terminal's own 16 |
| `run` (module) | A run's lines in the terminal's own screen: `phase`, `board` and `summary` make the lines from `Said`, `Board`, `Bar`, `Summary`, `Ended`, `Fact`, `Mark` and `Tone`; `Painter` redraws the board in place without raw mode, so Ctrl-C still reaches the run; `ansi` and `plain` turn lines into text; `size` reads the terminal size |
| `settings` | `saved_theme` and `with_theme`: read and edit the text of `tui.toml`, the view's own settings file in the home. The caller reads and writes the file, so the view needs no store. `MAX_BYTES` bounds a read |

## Depends on

- `fastgate-status`, because every page draws the `Status` document that `fastgate status --machine` prints, so the view cannot disagree with it.
- `fastgate-base`, for the clock the view's "updated" times read and the byte and duration formatters its pages print sizes and times with.
- `ratatui`, for the terminal backend, the layout and the widgets.
- `toml_edit`, to change the theme in `tui.toml` and keep the rest of the file as it was written.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-tui`). `src/tests.rs` draws every page on ratatui's test backend from a fixed document and compares the result with the committed screens in `tests/screens.txt`. `src/run/tests.rs` does the same for run lines at 80 and 120 columns against `tests/run-screens.txt`. After a deliberate change to a screen, run with `FASTGATE_WRITE_SCREENS=1` to write the file again, and read its diff before you commit it.

Run them with `./ctl test fastgate` from the repo root, or from `apps/fastgate` with `../../scripts/common/memory-scope.sh -- cargo test -p fastgate-tui`.
