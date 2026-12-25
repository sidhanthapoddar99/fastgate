# live-tools

The tools that fastgate's tests start for real: pytest, Vitest, Jest, Bun, TypeScript and the .NET SDK, each in one pinned version. The tests that need one are marked `#[ignore]`, because a plain `cargo test` brings none of them.

```sh
fastgate run live-tests      # all of them, as a check of their own
umask 077; ../scripts/common/memory-scope.sh -- bash ../scripts/release/live-tests.sh runners::web::real
```

The second line, from `fastgate/`, runs those whose name holds the word.

The script installs everything on its first run: the programs with mise, the packages into `fastgate/target/live-tools/`. The tests also need Docker, and the network for NuGet's packages.

| File | What it pins |
|---|---|
| `mise.toml` | Bun, Node, Python and the .NET SDK |
| `vitest/`, `jest/`, `typescript/` | one npm package with all it needs, in `package-lock.json`. Each has a folder of its own, because a test copies the whole `node_modules` |
| `pytest/requirements.txt` | pytest and pytest-xdist with all they need, made from `requirements.in` |

To raise a version, change it in `package.json` or `requirements.in` and write the lock file again in that folder:

```sh
npm install --package-lock-only --ignore-scripts
uv pip compile --universal --python-version 3.14 --generate-hashes --no-header requirements.in -o requirements.txt
```
