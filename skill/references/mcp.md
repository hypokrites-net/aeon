<!-- SPDX-License-Identifier: BSD-3-Clause -->

# MCP server

`aeon mcp --root ROOT` speaks MCP over stdio (newline-delimited JSON-RPC
2.0). It opens no port; each client starts its own copy. ROOT is Aeon's state
dir holding `records/` (with its SQLite build), `logs/`, `tasks/`, `config/` and `market/` (default: the state dir, never the current directory).
Every tool returns one text item containing JSON. Only `flag_runs`, `strike_runs`, `unstrike_runs`, `stop_run`, `dispatch`, `event` and the `agents_add`, `agents_set`, `agents_remove` tools can write; the agents tools use Aeon's own home, not ROOT.

| Tool | Arguments | Same data as |
| --- | --- | --- |
| `ledger_report` | none | `aeon ledger report --json --root ROOT` |
| `ledger_cost` | none | `aeon ledger cost --json --root ROOT`, priced from the stored ROOT/records.db (no rebuild) |
| `ledger_survival` | `commit` (optional prefix) | the survival rows `aeon ledger survival` stored; never runs git |
| `agent_status` | `agent` | `aeon runs --json --root ROOT/logs`, grouped by agent: `{"agents": {NAME: {"states": {STATE: n}, "active": [run rows]}}}`; active = running, quiet or stalled |
| `agent_runs` | `agent`, `task`, `since` (RFC 3339) | ledger runs from ROOT/records/*.jsonl: `{"runs": [{"run_id", "agent", "task", "ts", "stages"}]}`; `ts` is the run's earliest timestamp. A run that counts in no figure has `struck`: `{run_id, from, fault, reason, by, ts}` |
| `queues` | `agent`, `state` (queued, started, running) | ROOT/tasks: `{"rows": [queue row + "queue", "state", "pid"], "skipped": [{"file", "row"} or {"file", "error"}]}`; `skipped` names rows that are not objects and files that are not a JSON list, and is absent when there are none |
| `profile` | `agent` | `aeon profile --json --root ROOT` |
| `runs` | none | `aeon runs --json --root ROOT/logs` without writing flag records; a lost, orphan, leftover or stalled run has `zombie`, and those ROOT/events.jsonl knows elsewhere are added |
| `quota` | `agent` (optional) | Latest stored readings from ROOT/records.db in `aeon quota --json` format, without refreshing local logs. `unavailable_since`: the window ended, unknown now; `probe_failed_at`: a later probe failed, the figure is old: do not dispatch on it as fresh |
| `agents_list` | none | `aeon agents list --json` |
| `agents_add` | `name` (required), `host`, `cli`, `models`, `pairs`, `default`, `default_effort`, `retired` (true: no longer used) | `aeon agents add NAME --host H ...` |
| `agents_set` | `name` (required), `host`, `cli`, `models`, `pairs`, `default`, `default_effort`, `retired` | `aeon agents set NAME ...` |
| `agents_remove` | `name` (required) | `aeon agents remove NAME` |
| `flag_runs` | `run_ids`, `run_id`, `by`, `reason`, `fault`, `evidence`, `fix`, `dry_run`, `include_landed`, `agent`, `model`, `effort`, `task`, `cause`, `since`, `until`, `match` | Propose with evidence and a fix. Preview unless dry_run is false. |
| `strike_runs` | `run_ids`, `run_id`, `by`, `reason`, `fault`, `evidence`, `fix`, `dry_run`, `include_landed`, `agent`, `model`, `effort`, `task`, `cause`, `since`, `until`, `match` | Propose to leave runs out: at once only when by names the orchestrator that created them and this account has its key, else a flag that waits. Preview unless dry_run is false. |
| `unstrike_runs` | `run_ids`, `run_id`, `by`, `dry_run`, `agent`, `model`, `effort`, `task`, `cause`, `since`, `until`, `match` | The same, to count runs again. Preview unless dry_run is false. |
| `stop_run` | `run_id` (required) | `aeon stop RID` for a run under ROOT/logs or where ROOT/events.jsonl says it logs; waits for the wrapper to acknowledge the stop, ends the rest of the run's own tree when the wrapper is gone, and never starts a run |
| `dispatch` | `task` (required, an A2A Task whose id is TASK::PROJECT or whose metadata names the project), `command` (array) | `aeon run --a2a FILE` under ROOT; returns taskId, runId, pid. A task without `liminal.agent` is refused: Aeon never chooses one |
| `event` | `type` (required), `task` (required), `subject`, `repo`, `outcome`, `reason`, `agent`, `model`, `effort`, `run_id`, `title`, `reviewer`, `at`, `commit`, `added`, `removed`, `test_lines`, `code_lines` (integers), `cost_usd` (number) | `aeon event TYPE --task ID::PROJECT ...`; returns the CloudEvent |
| `card` | none | `aeon card` |
| `protocols` | none | `aeon protocols` |
| `bench_results` | none | One row per agent from `aeon bench report --json --root ROOT/bench`, selected by greatest `last_run`. |
| `tuning` | `agent` | Stored tuning parameters per agent from ROOT/tuning-state.json, as `aeon tune show --json --root ROOT` serves them. Read only: Aeon serves them on request and never applies them. |
| `report_list` | none | `aeon report list`, plus `built.json`/`built.html`: the dates under ROOT/reports/NAME |
| `report` | `name` (required), `day` (YYYY-MM-DD or `today`), `format` (json, html) | json: ROOT/reports/NAME/DAY.json when built, else `aeon report NAME json --day DAY`; html: the built page, else the report's rendering (hourly falls back to ROOT/reports/DATE.html only if native rendering fails) |
| `market` | none | `aeon market show --json --root ROOT/market`, cut to `date`, `standard_price_per_task`, `basket` and `sources` (NAME: url, accepted, flags, fetched); never fetches |

Agent names match without case; a filter that matches nothing returns an
empty list, not an error. A bad `since` or `state` gives `isError: true`.

Resources: `report://NAME/today/json` (computed on each read),
`report://NAME/today/html` (the page built for today, in UTC; -32002 when
none is built yet), `report://NAME/DATE/json` and `report://NAME/DATE/html` (mimeType
`text/html`), the files `aeon report NAME build` wrote. `resources/list`
names today/json for each report, today/html when today's page is built,
and every built date. An unknown report,
or a date not built, is -32002; with the `report` tool an unknown report or a
day without HTML is -32602.

For the three ledger tools a missing ROOT/records.db gives `isError: true` and `{"error": "..."}`. Run
`aeon ledger build --root ROOT` first. Error codes: -32700 bad JSON,
-32600 invalid request, -32601 unknown method, -32602 bad params,
-32002 unknown resource. A refused `stop_run` returns `isError: true` with
the CLI's refusal message.

## Claude Code

`claude mcp add aeon -- aeon mcp --root ROOT`, or in `.mcp.json`:

    {"mcpServers": {"aeon": {"command": "aeon", "args": ["mcp", "--root", "ROOT"]}}}

## Codex

In `~/.codex/config.toml`:

    [mcp_servers.aeon]
    command = "aeon"
    args = ["mcp", "--root", "ROOT"]

## Gemini CLI

In `~/.gemini/settings.json` (or the project's `.gemini/settings.json`):

    {"mcpServers": {"aeon": {"command": "aeon", "args": ["mcp", "--root", "ROOT"]}}}

## Local models (Ollama, llama.cpp)

Neither server speaks MCP itself; use an MCP client that drives a local
model, such as `mcphost` or `ollmcp` for Ollama, or any client pointed at
llama.cpp's OpenAI-compatible `llama-server`. They take the common
`mcpServers` file:

    {"mcpServers": {"aeon": {"command": "aeon", "args": ["mcp", "--root", "ROOT"]}}}

for example mcphost given the model "ollama:qwen3-coder" and this file as
its config. Pick a
model with tool calling; small models may need the tool output summarised.
