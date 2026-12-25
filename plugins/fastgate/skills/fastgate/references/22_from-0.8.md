# From 0.8 to 0.9

fastgate 0.9 reads only YAML files in `.fastgate/`. A project with a `fastgate.toml` stops with one error that names `fastgate config migrate`, which writes the new files. 0.8.1 is the last release that reads the old ones, and `fastgate config migrate` is the only command of 0.9 that still does.

## The way

Ask the user before you install 0.9, because every project on the computer then needs the new files.

1. **Keep 0.8.1 beside it**, for the projects that have not moved:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh \
     | sh -s -- --version 0.8.1 --to ~/.local/share/fastgate-0.8.1 --yes
   ```

   Both share `~/.fastgate`. Start it by its full path, `~/.local/share/fastgate-0.8.1/fastgate`.
2. **Commit** what is open in the config, so that Git is the way back.
3. **`fastgate config migrate`** shows every new file and writes nothing. At the end it lists what it could not carry over, each with its file and line.
4. **Read both.** The list is your work, § What is left to you.
5. **`fastgate config migrate --write`** writes the new files. The old ones stay, and fastgate reads the new ones from now on. It never writes over a file that you made. It compares both sides, the tools, packages, filters, variables and limits of each check, and writes nothing when a check would get lost.
6. **`fastgate check`**, and correct what it names.
7. **`fastgate gate --all`** runs everything once. Compare the number of tests with the last run of 0.8.1.
8. **`fastgate config migrate --remove-old`** deletes the old files. It refuses while the new ones do not load or an old one is not committed.
9. **Commit** the new files and the removal together. Then change what calls fastgate: scripts, hooks, CI and the project's own docs (§ Other places).

- `fastgate config migrate --check` exits 1 while old files are there, for a CI. `--json` gives the lists.
- `fastgate config migrate --global` writes `~/.fastgate/fastgate.yaml` from the `fastgate.toml` there. The old file stays as it is: 0.8.1 reads the old one and 0.9.0 the new one, so change a setting in both while you use both. `fastgate check` names the old file. Delete it when no project of this computer needs 0.8.1 any more. A file with only comments, as 0.8 made it, needs no move.
- A config from before 0.4.2: run `fastgate config migrate` of 0.8.1 first.
- Another branch or worktree moves when it takes this commit. Until then use 0.8.1 there.
- Stored passes and learned times stay where the check is still the same one. The others begin anew, so the first run takes longer.

## Where each thing goes

| Before | Now |
|---|---|
| `fastgate.toml` `[general]`, `[gate]`, `[merge]`, `[vulnerabilities]` | the same words in `.fastgate/fastgate.yaml` |
| `[test]`, and in `[cache]` `reuse`, `env-mode`, `pass-env`, `strip-session-env` | `checks`: `limit`, `case-limit`, `reuse`, and `variables` with `mode`, `keep`, `remove` |
| `[rust]`, `[typescript]`, `[python]`, `[go]` | `languages/<language>.yaml` |
| `[warnings] unowned-code = false` | `quiet: [unowned-code]` |
| `[step.<name>]` | `recipes/<name>.yaml` |
| `[database.<name>]`, and a resource file with `prepare`, `start`, `stop`, `release` | a service in `resources/<name>.yaml`, for a database with `scripts/pg.sh` |
| `[target.<name>]` in a boundary | a group under `test`, called `<boundary>.<name>`, or a `custom` |
| a target with `rung` | nothing: lint, format and type check come by themselves, and stand as `false` where 0.8 had none. Its settings go under `lint`, `format`, `typecheck` |
| `needs` | `recipes`, `resources` or `after`; inside a recipe or a service `depends-on` |
| `budget`, `timeout` | `case-limit`, `limit` |
| `cwd`, `runner`, `threads` | `root`; `language` and `tool`; `parallel` |
| `inputs`, `outputs`, `rewrites` | `reads`, `writes`, `writes` |
| `filter`, `case-prefixes`, `run-ignored` | `only`, `only`, `ignored` |
| `lib = true`, `test = [...]` | `programs: [lib, http]` |
| `selection = "opt-in"`, `"affected"` | `when: asked`, `when: change` |
| `tier = "heavy"` | `when: asked`, with a `case-limit` of its own |
| `cache-inputs = "never"` | `reuse: false` |
| `[gate.without-paths]` | `except` under `lint` and `typecheck` |
| `data-readers`, `.fastgate/reads.toml` | `reads` and `looks` of the group |
| `[[rule]]`, `[group]`, `reaches`, `covered-by`, `follows` | gone. A boundary owns the file, `uses` hands an edit on, and `reads` names the rest |
| `include`, `docs = "include"` | a `!` line in `.fastignore` |
| `ignore` of a boundary | a `!` line under `paths` |
| `.fastgate/skip.toml` | `.fastgate/skip.yaml` |
| `[general] include`, `fastgate.extra.json` | gone. The files of the folder take their place |
| `fastgate.local.toml` | `.fastgate/local/` |
| `config-dir` | the variable `FASTGATE_CONFIG_DIR` |

## What is left to you

- **A lint, format or type check that is off.** 0.8 ran only the checks that the config named. 0.9 brings them with the language, so the migration writes `lint: false`, `format: false` or `typecheck: false` in the file of the boundary or the language where 0.8 had none. The end of its output names each place. Take a line out to turn that check on, then run `fastgate gate --all`.
- **A boundary with two languages.** Make one boundary for each. The same paths may stand in both.
- **A rule or a group** that gave files to a target. Name them in `reads` of the group, or in the `paths` of a boundary that others `uses`.
- **A command target that ran a known tool**, such as `sh -c "cd web && bun test"`. As a `test` group it gets its own list of tests; as a `custom` it goes on as before.
- **A `custom` without `reads`** runs every time. Add `reads`, or `reads: []` when it opens nothing besides its boundary.
- **A database.** Look at what the tests need: `refresh: each-test` for Rust, `refresh: true` or a fixture for pytest. The login of a copy is no superuser now (`18_resources.md` § PostgreSQL).

## Other places

- **Names on the command line:** `fastgate run api` runs the whole boundary, `fastgate run api.unit` one group, `api.lint` one lint.
- **Flags:** `--budget` and `--timeout` are called `--case-limit` and `--limit`, and the old names still work, as do `FASTGATE_BUDGET` and `FASTGATE_TIMEOUT`. `--tier` and `FASTGATE_TIER` stop with an error: name the group, because `when: asked` runs only then.
- **`--set`** takes the new words: `--set checks.case-limit=5s`.
- **`fastgate config schema`** has `--home` in place of `--global`, and no `--fragment`.
- **`fastgate db`:** out of the help; `db status`, `session`, `copy`, `drop` and `wrap-db` stop with FG1001 in a new-form project. `fastgate db gc` still runs everywhere to remove databases an older fastgate left behind.
- **CI:** cache the same folders, and look for the new names in the scripts that read `--json`.
