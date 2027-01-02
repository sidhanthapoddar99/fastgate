# Contributing to fastgate

Bug reports, ideas and pull requests are welcome.

## Report a bug

Open an [issue](https://github.com/sidhanthapoddar99/fastgate/issues) with:

- what you ran, and what you expected;
- what fastgate printed, with its error code (`FG1234`);
- `fastgate --version` and your system;
- your `.fastgate/` folder, if you can share it.

A skipped test that should have run is the most serious bug there is. Please add what `fastgate why <check>` says.

## Build and test

The program is one Cargo workspace in `fastgate/`. rustup installs the Rust version it pins.

```sh
mise trust && mise install      # the pinned tools
./ctl setup                     # settings and folders
cd fastgate && cargo build      # a development build
```

fastgate tests and checks itself, so [install the latest release](README.md) first. Run the tests for what you change, and the whole project before a pull request. `ctl` needs Linux or WSL.

```sh
fastgate run --filter <part of a test's name>
fastgate run --delta main       # every check that your change reaches
fastgate run                    # rustfmt, Clippy, the cross checks, every test and ./ctl check
```

[`AGENTS.md`](AGENTS.md) lists the crates, one job each, and the rules of the code. Coding agents read it too.

## Pull requests

- One change in each pull request, with a test that fails without it.
- When the code cannot be sure of an answer, it returns an error. A wrong pass is never acceptable.
- Leave `fastgate/VERSION` as it is. The maintainer raises it.

By contributing you agree that your work is under the [MIT license](LICENSE).
