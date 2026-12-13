# fastgate-lang-web

Holds everything fastgate knows about Vitest, Jest and Bun, behind the run crate's `Language` hook, so the run crate never names it. It recognises its targets and has no runner yet, so the config loader refuses them with `FG2040`.

## Public API

| Item | What it gives |
|---|---|
| `Web` | the run's `Language` for the tests of a TypeScript or JavaScript project. The CLI registers it |

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills and the runner contract.
- `fastgate-workspace`, for the typed run config: `Run`, `Suite` and `SuiteTool`.
