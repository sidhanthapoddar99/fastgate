# Recipes: files that a check needs

A recipe makes files, such as generated types or a WASM build, and then ends. It stands in `.fastgate/recipes/<name>.yaml`. fastgate runs it only when a check that must run needs it, and keeps each part by itself: when nothing changed that it reads, it does not run again. Something that must stay on while tests run is a service (`18_resources.md`). A command that makes no files is a `custom` check (`20_boundaries.md`).

```yaml
# .fastgate/recipes/types.yaml
language: typescript                # of the script, so that its imports count by themselves
run: [bun, scripts/make-types.ts]
reads: [schema/openapi.yaml]        # what the script opens
writes: [web/src/api-types.ts]      # what it makes
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
recipes: [types]                    # for every group of tests

typecheck:
  recipes: [types]                  # the type check names its own
```

## Several blocks

A recipe with several parts has `blocks`. Each one is kept by itself, so a new word list does not build the engine again:

```yaml
# .fastgate/recipes/engine.yaml
language: python                    # for every block that has none of its own
blocks:
  words:                            # engine.words
    run:                            # in order; when one fails, the block fails
      - [python, scripts/clean.py]
      - [python, scripts/words.py]
    reads: [scripts/words.csv]
    writes: [data/**]
  wasm:
    language: rust
    depends-on: [words]             # it may read what `words` wrote
    packages: [engine]              # the crate, with everything that it uses
    root: crates/engine             # where the command starts
    run: [wasm-pack, build, --out-dir, ../../web/src/engine]
    writes: [web/src/engine/**]     # from the main folder, also with `root`
```

Blocks run side by side, unless one depends on another. A boundary names the whole recipe, `engine`, or one block, `engine.words`.

When checks run beside recipes, ready blocks share up to half the run’s threads. A block asks for its highest average core use across successful runs with the same settings, rounded up. This keeps a busy run from permanently slowing a parallel build. Without a CPU measurement it asks for the full half. A waiting block needs none.

For example, on eight threads, `words` can start with four while `wasm` waits. If `words` used one core, next time an independent check with `parallel: true` can take seven. A script that starts workers should respect `$FASTGATE_LEASE_THREADS`. The number can change between runs and stays fixed once the command starts. When all checks wait for recipes, the commands still get the run’s width.

| Key | Meaning |
|---|---|
| `description` | what it makes |
| `recipes` | at the top: other recipes that run first |
| `blocks` | the parts. With only one, leave it out and write its options at the top |
| `run` | one command, or a list |
| `reads` | files that the commands open and don't name, docs too: § What you have to name in `reads` |
| `writes` | files that the commands make |
| `ram-folder` | disposable working directory for this block, off by default. It needs fastgate 0.12.2, so raise `min-version` with it. See below |
| `depends-on` | blocks of the same file that run first |
| `language` | of the code that it builds or runs. fastgate then finds that code itself: a script and its imports, or the `packages` |
| `packages` | Rust, Go: these packages, and everything that they use |
| `platform` | the system that it builds for |
| `args` | values for `{name}`. A boundary can't change them |
| `env` | variables. The block's own win, name by name |
| `export` | names of its `env` that every check gets which names the block in `recipes`, such as the folder that it made. The check's own `env` wins. A name of `request` can't be one, because the block has ended by then |
| `limit` | for one block. Normal `60m` |
| `root` | the folder where the commands start |
| `request`, `cleanup` | § A server for a moment |
| `reuse` | `false` runs it every time |

At the top, `language`, `platform`, `args`, `env`, `limit` and `root` hold for all blocks. Every option once: `templates/complete/recipes/comprehensive.yaml`.

## A disposable build folder in the RAM cache

Use this when a tool already takes a working directory through an environment variable and can recreate everything in it. The tool must make the same published files with an empty directory or a warm one. The first build measures the original directory and the run’s memory peak on disk. Later eligible Linux runs can give the block a private RAM directory for both `run` and `cleanup`.

In one trial, the first edit with an empty RAM folder rebuilt everything and took 57 seconds longer than on disk, while the next four edits together took no extra time.

```yaml
# .fastgate/recipes/generate.yaml
env:
  BUILD_ROOT: "{project}/target/generator"
blocks:
  tables:
    ram-folder:
      variable: BUILD_ROOT
    run: [sh, scripts/generate.sh]
    reads: [scripts/generate.sh, data/**]
    writes: [generated/tables/**]
```

The script reads `$BUILD_ROOT` for scratch and publishes tables to `generated/tables`. Keep the original folder inside the checkout, free of links and separate from every block’s published files. A relative value starts at the block’s `root`. Prefer `{project}/...` when blocks start in different places. Never export the variable. Never put the only copy of an output there. A cleared or lost RAM folder starts empty. The SSD working files are left as they were.

The machine owner sets `ram.budget`. The queue reserves growth under the same RAM cache limit as Rust. Low memory, unsupported machines and commands without a retry use disk. If a folder exceeds its reservation or a run using it stops for memory, fastgate can repeat once with folders on disk (FG8038). A normal command failure still fails. No compiler wrapper is required.

Read `ram_cache.recipes` in `fastgate run --json` for placement and the reason for a disk build. A kept block runs no command and asks for no space. Deleting a published file forces regeneration.

## When a block runs again

- a file in `reads`, a file, folder or script that a command names, its code, a command line, `env`, `args` or a tool changed;
- a file in `writes` is missing, or somebody changed it;
- a block or a recipe before it wrote something else. When that one wrote the same content again, this one stays.

**It runs every time** without `reads`, `packages` and a `language`, because nobody knows what it opens, and without `writes`, because nobody can say that the files are still there. The second case also gives a warning.

A recent output is read again even when its size and timestamp match. Settled outputs with unchanged metadata can reuse their saved digests.

Keep inputs stable until the recipe finishes. A temporary file that appears and disappears inside an ignored input folder between the two file checks can go unnoticed.

When something that a block reads changes while the block runs, the checks go on with what it made, and the next run makes it again.

**`reads: ["**"]` makes a block run after every edit.** Name the folder that the script really opens.

## What it counts for a check

Every file that it made, by its content, for each check and block that names it, and for each check behind a recipe that waits for it. So nobody needs `reads` for these files, also when Git ignores them. A check that needs only a part of a large copy names that part in `reads`: files below the recipe's `writes`. Then only those count. A link into `node_modules` or another tool's cache counts by where it leads.

On Unix the execute bit counts too. For example, a recipe with `writes: [out/tool]` that changes `out/tool` from mode 755 to 644 brings its checks back even when the bytes match. A change from 755 to 700 alone keeps their passes. A check that depends on other permissions needs `reuse: false`.

For a Rust test group with `recipes: [types]`, a change to the schema may rerun `types`. If the files that count match the last verified whole pass in this checkout, the recipe adds no tests. A separate edit to `store/src/lib.rs` can still run only the packages that use `store`. A changed output or a missing comparison keeps the whole group. A pass of some packages covers only those packages.

A broad `writes: [target/view/**]` skips tool caches inside the copy, including `__pycache__`, `node_modules/.vite`, `node_modules/.vite-temp` and folders with a valid `CACHEDIR.TAG`. Only a `.vite` directly under `node_modules` is a cache, so `dist/.vite/manifest.json` still counts, as do copied sources in `src/coverage/`. To count an output inside a cache, name it directly, for example `writes: [web/node_modules/.vite/deps/**]`.

When a recipe made a check run again, `fastgate why`, the reports, `fastgate analyze reuse` and `fastgate improve` name it: `recipe <name>`. On Linux fastgate also sees whether the check opened any of the files that changed. When it opened none, it says how much time was lost and which `reads:` line to try. It tried that line on the kept runs only, so it can miss a file: after you paste it, change a file that the tests need and see them run. When a check lists the top folder of the copy, no line can help, and the recipe should copy less.

## What you have to name in `reads`

**These count by themselves,** by their content: the code that `language` or `packages` finds, and each word of a command or of `env` that names a file or a folder of the project. Of a folder every file counts that Git does not ignore, and a script brings the scripts that it sources or starts. A data file that Git ignores doesn't count by its name alone: for `run: [cp, made/data, out/copy]` write `reads: [made/data]`.

**Name every project file the command reads.** Put any input that does not already count in the recipe’s own `reads`, or in the block that opens it. Include settings and data chosen at run time. A check can run again on stale output if only the check’s boundary names the input.

For example, if the script opens a schema, the recipe needs that schema even when the consuming check has `paths: ['**']`.

```yaml
language: typescript
run: [bun, scripts/make-types.ts]   # the script and its imports count
reads: [schema.json]                # the script opens it: readFileSync("schema.json")
writes: [web/src/api-types.ts]
```

After writing a recipe, audit a check that uses it on Linux. For a check named `web.unit`, run `fastgate check --reads web.unit`. Run it alone in the checkout. Another command’s file opens can appear in the report. Ordinary runs do not check a recipe’s list of reads, even when it always runs beside another job.

The audit compares the combined reads with the check’s inputs. It can miss a recipe input inside the boundary’s `paths`. It can also suggest adding a file to the check when the recipe opened it. In that case add the file to the recipe. Verify by editing the input and running `fastgate run web.unit` again. Confirm that the recipe ran and the generated output changed as expected.

- When a script builds the name of a program only at run time, nobody can follow it, and every file of the checkout counts until the recipe has `reads`. `fastgate check` names the place (FG4024). With `reads`, what you say there holds: a script behind such a name counts only when `reads` holds it. The same goes for a service and a `custom`. `fastgate check --reads <check>` names the files that a check opens.
- `$FASTGATE_RUN_DIR` is a folder of the run for the command's own files.

## A server for a moment

A recipe that needs a database while it runs starts one itself, because a recipe can't use a service. `request` gives it a free `port`, a `name` that nobody else uses or an empty `folder`, and `cleanup` runs at the end, also after a failure. Ctrl-C gives cleanup time to run before fastgate exits. Keep cleanup safe to repeat because a hard kill can leave it for the next run. `templates/recipes/sqlx-prepare.yaml` does it with PostgreSQL.

## Traps

- **Two ways are two blocks.** When a dev and a release build write to two folders, write two blocks.
- **Keep writes separate.** A recipe and a service must not touch the same file when either writes it. The loader can miss an overlap between different patterns such as `state/*/file.sql` and `state/api/*.sql`. Give each writer its own folder.
- Two blocks must not write the same file. Neither waits for the other, so make the file in one of them.
- **A check starts as soon as the recipes that it names have ended**, and one that names none starts at once, beside them. So name the recipe in every check that opens one of its files, also when that check found the file by luck so far, and in any test group whose service (directly or through `depends-on`) reads a file the recipe writes (FG2013 at load). A `custom` whose command or script names such a file, and not the recipe, can't run (FG6024, and FG2013 in `fastgate check`). For a test group, run `fastgate check --reads <check>`: it gives the `recipes:` line.
- **Lint and format wait for no recipe**, so commit a generated file that they need, or leave it out with `except`. Only Rust's Clippy, which is lint and type check in one run, waits for `typecheck.recipes` (unless `typecheck: false`).
- **A block does not see your shell**, only `PATH`, `HOME` and a few more, and its own `env` (`02_config.md` § The variables that a check sees).
- **Another worktree makes its own files.** fastgate keeps no copy of them.
- When a block fails, each check that needs it can't run (FG6025), and the run exits 3. The others go on.
