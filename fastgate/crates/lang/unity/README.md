# fastgate-lang-unity

Holds everything fastgate knows about the Unity Editor's test runner, behind the run crate's `Language` hook, so the run crate never names it. It recognises its targets and has no runner yet, so the config loader refuses them with `FG2040`.

## Public API

| Item | What it gives |
|---|---|
| `Unity` | the run's `Language` for the tests of a Unity project. The CLI registers it |

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills and the runner contract.
- `fastgate-workspace`, for the typed run config: `Run`, `Suite` and `SuiteTool`.
