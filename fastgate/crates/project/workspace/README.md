# fastgate-workspace

Reads a project's and the machine's config, finds its targets in its manifests, reads verified Git facts, and selects the targets a change needs, each with its reason.

## Public API

| Module | What it gives |
|---|---|
| `config` | `load`, `load_global`, `find`, `LoadOptions`, `Loaded`, `LoadedGlobal`: the config from every layer, lowest first: built-in defaults, this computer's `~/.fastgate/fastgate.yaml`, the project's `.fastgate/` (`fastgate.yaml` and one file per boundary, language, recipe and resource), what one person has in `.fastgate/local/`, `FASTGATE_*` variables and flags. Every value keeps its `Source`, and every fault is a `Diagnostic` with its file, line, column and key. The result is a `Config`: the selection model, what each target runs (`Run`, `RunKind`, `Step`, `RunGraph`) and the defaults |
| `config::form` | The config as a person writes it. `form::keys` holds the types of the files, the one definition that the loader, the JSON Schemas and `config explain` all read; `form::lower` makes the model from them, with what the code of the project says; `form::yaml` writes the files for `init` and `config migrate` |
| `config::keys` | The model's own keys as typed structs, `project`, `global`, `options` and those of a target. Up to 0.8 people wrote them in `fastgate.toml`; only `config migrate` and the tests' fixtures still read that |
| `config::migrate` | `form::steps`: what `config migrate` does, from the files of 0.8 to the ones in `.fastgate/` |
| `config::tree`, `config::de` | each layer as a tree of values with their sources, the merge, and a serde reader that reports every unknown key in one pass |
| `config::view` | `show`, `explain`, `schema` and `catalogue`: what `config show`, `config explain`, `config schema` and the settings of the live view print |
| `config::secret`, `config::session_environment` | how a secret value is masked (which names mark one is `fastgate_base::secret`); which inherited terminal variables a run strips |
| `select` | `select`, `explain`, `trace`, `full`, `for_rung` and `check_tree` over a `Compiled` model: changed paths in, a `Plan` with a `Reason` for every target out. It does no I/O |
| `git` | `Repo` (`open`, `changed`, `changed_since`, `changed_inventory`, `tracked`, `files`, `ignores`, `common_dir`, `linked`, `head`, `merge_base`), `in_a_checkout`, `Changed`, `Inventory`, `Inherited`, `keep_indexes_in` for the refreshed copies of new checkouts' indexes, and `Worktree` and `Target`, what a `--git` name means. git runs as a child, so its answers match a person's |
| `init` | `targets`, `Target`, `TargetConfig`: targets found in Cargo, Node and Python manifests without running any tool |
| `near` | `Near`, `Steps` and `placed`: work that ranks a run's test files against its change on a thread of its own while the test tool starts. It lists the checkout with Git, reads the files a scan names, writes the answer as JSON for the tool, and closes the answer when dropped, so late work writes nothing. `placed` gives each test's fewest steps to a changed file. The web runners use it |
| `check` | `Unit`, `Tool`, `Mode`, `Discovery` and `paths`: one lint, format or typecheck unit, which arguments fastgate keeps for itself, and its declared path operands |
| `imports` | `Sources`, `python::scan`, `js::scan` and `Reach`: which code files each Python or JavaScript test file can reach, read from the text of the files the caller gives, with no parser and no I/O. `Reach::chain` gives a shortest way from a test to a file, and `Reach::steps` each test's fewest steps to a changed file, from one walk back from the changed files. It may name too many files, never too few, and a test it cannot follow reaches everything |

## Depends on

- `fastgate-base`, for the amount and duration parsers and their schema patterns, the `FASTGATE_*` variable names, file identities for the folders an include glob walks, the path glob dialect, the secret-name rule, and `launch`, which starts git.
- `fastgate-diag`, because every config, selection and git fault is a `Diagnostic` with a stable code.
- `globset`, the one glob engine for rules, includes and path operands; path globs compile through `fastgate_base::glob::path`.
- `saphyr` and `saphyr-parser`, for the YAML files of the config.
- `toml`, `toml_edit`, `jsonc-parser` and `serde_json`, for the manifests, the config files of 0.8, the JSON views and the `package.json` and `tsconfig.json` files the import scan reads.
- `serde` and `schemars`, to read the typed keys and generate the JSON Schemas from them. schemars, and `config::explain` and `config::schema` with it, build only with the `schema` feature. It is on by default for this crate's own tests; the workspace takes this crate without it, and the CLI turns it on.
- `tempfile`, for the copy of the index that git reads, so the checkout's own index is never written.
- `libc` and `rustix` (Unix), to open a config file or manifest without waiting on a pipe or following a link.

Its tests also use `jsonschema`, to check documents against the committed schemas, and `regex`, to check the name pattern.

## Tests

The integration tests are one harness, `tests/main.rs`: the form of `.fastgate/` in `tests/config/form/`, loading, inspection and paths in `tests/config/`, git in `tests/git/`, selection in `tests/select/`. `tests/config/fixtures/every-key/` sets every key of the model. Unit tests sit beside the code. Run them with `fastgate run project` from the repo root, or from `fastgate`:

```sh
cargo test -p fastgate-workspace   # under the repository's memory guard, which AGENTS.md names
```
