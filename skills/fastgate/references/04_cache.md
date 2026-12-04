# Cache and run retention

Selected lint, typecheck and test targets run fresh. The configuration still
accepts `cache-inputs = "declared"` and directory exclusions for declared input
inventories.

`fastgate cache status` lists retained ordinary results, cache history and run
artifacts. Use `--json` for the structured output. `fastgate cache prune`
previews which entries are beyond retention. Add `--apply` to perform the sweep.

Set `keep-days`, `max-pass-bytes` and `max-trace-bytes` under `[cache]` in the
fastgate home's `fastgate.toml`. The byte limits are per project and prune
older entries first. Logs in a custom directory follow that directory's own
retention.
