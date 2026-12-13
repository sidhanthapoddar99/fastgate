# Cache and run retention

Selected lint, typecheck and test targets run fresh. mypy alone can keep a cache of
its own, when `[python.typecheck.mypy] incremental` is on. The configuration still
accepts `cache-inputs = "declared"` and directory exclusions for declared input
inventories.

`fastgate cache status` lists retained ordinary results, cache history and run
artifacts. Use `--json` for the structured output. `fastgate cache prune`
previews which entries are beyond retention. Add `--apply` to perform the sweep.

Set `keep-days` and `max-pass-bytes` under `[cache]` in the fastgate home's
`fastgate.toml`. Limits apply per project and prune older entries first.
For existing trace archives, `max-trace-bytes` controls how much of that
history to keep. Logs in a custom directory follow that directory's own retention.
