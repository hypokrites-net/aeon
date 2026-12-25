# Reports and export

[Manual](README.md)

## Contents

- [`aeon report`](#aeon-report)
- [`aeon history --json`](#aeon-history---json---days-n)
- [`aeon mcp`](#aeon-mcp---root-dir)
- [Export](#export)

## `aeon report`

```
aeon report list
aeon report NAME [json|--json|text|build] [--root DIR] [--day YYYY-MM-DD] [--host ID|--by-host]
aeon report agent --agent NAME [json|--json|build] [--root DIR] [--day YYYY-MM-DD] [--host ID|--by-host]
```

| Option | Meaning |
| --- | --- |
| `json`, `--json` | print the whole report as JSON; also what you get without a format, except for `ledger` and `usage` |
| `text` | print it for reading; only `ledger` and `usage` have this form |
| `build` | write it to files, see [below](#files-of-a-report) |
| `--root DIR` | read another state dir |
| `--day D` | report on that day instead of now |
| `--host ID`, `--by-host` | the records of one computer, or a report for each ([hosts](hosts.md)); `build` takes only `--host` |

The fields of every report are in the [JSON reference](../../skill/references/json.md).
A day is the UTC day, from midnight to midnight, as on the screen and in
`aeon history`. Only [`aeon export --brief`](#export) counts days in another
zone, and its document names it.
A part whose source is missing has `stale_since` and names the source in
`missing`. A figure that is not known is null, never 0.

### hourly

What did the agents do in the last 24 hours and 7 days, and at what cost?
It ends at the start of the current hour, or with `--day` at the end of that
day. It has runs, landings, ratings, cost and code lines per
agent, the use of each plan against its week, flagged runs, runs that wait for
a review, and what needs you from `reports/notes.md`. Prices come from
`market/prices.json` and are not fetched.

### weekly

What did the week bring, and is each agent ahead of or behind an even pace?
It covers Monday to `--day`, or to today.

### agent

How did one agent do, run by run? Each run has `wall_s`, its real time, and
where the record of its end tells it `active_s`, the time without pauses
and freezes (else `null`). It needs `--agent NAME` and covers Monday
to `--day`, or to today, and that last day by itself. It
adds what the agent is good and bad at from all records.

### ledger

How many lines are still alive after 0, 7, 30 and 90 days, and what did they
cost? It is the document of `aeon ledger report` and covers all records;
`--day` changes nothing.

### usage

Who used how much of each provider account? One account often serves several people
and orchestrators, and it is also used on the web, a phone or another computer.

```
Codex (plus-main): 25.0% used since 2026-12-21 00:00 UTC, read 2026-12-24 13:00 UTC
                                  USED  RUNS  MINUTES
  person          Ben             7.0%     1       60
  person          Ana             5.0%     2       90  estimate
  orchestrator    orc             7.0%     1       60
  orchestrator    sly             5.0%     2       90  estimate
  system account  a-3fa9c1       12.0%     3      150  estimate
  outside Aeon                   13.0%     -        -
```

- It covers the week of the plan that the newest reading is of, from its last reset, and for
  OpenRouter the dollars since money was last paid in.
- **What a run used** is what the account lost between the reading when it began and
  the one when it ended, or what its record says itself. Its dollars are its cost.
- **`estimate`:** several runs worked at once, nobody read the account just when a run
  began and ended, the run was started more than once, or it still works. What the
  account lost meanwhile is split by the minutes each of them worked in that time.
  Codex and Claude tell their share only while they work, so the figure known at the
  start of a run can be hours old: what was used elsewhere since is then in the estimate.
- **`outside Aeon`** is what the account lost while no run worked. Use elsewhere *while*
  a run works can't be told from the run's own and is counted to it.
- **People and orchestrators** are those of the signed task
  ([identities](identities.md)). A run without one is `not said`. A name that
  is an address is not shown.
- An account is called what you [call it now](usage.md#whose-account-aeon-tools), also in
  records with its mark or an earlier nickname. That needs a tool that says which account
  it uses: Codex does not, and after another nickname it counts as another account. When
  only one is named for an agent, what names none is counted to it as well.
- Runs that were struck are in it, since they used the account all the same. A run whose
  end is unknown (`lost`, or without an end for a day) has no share. `--host` does not go
  with it: an account is used from all of them.

### What a run costs

Every report counts a run once. A correction comes first, then the cost at
the run's end, then the drop of the balance, then the newest other record.
The cost counts at the time the run ended.

### Whose a commit is

Commits are read from the `git.trees` in [history.json](#aeon-history---json---days-n),
never fetched. A commit belongs to the agent in its last `Coded-By:` line.
Without that line it belongs to the agent that `git.authors` gives for the
author's address. All others are nobody's: `hourly` counts them in `commits`
and `by_repo` and shows them as `untagged`, but for no agent. Only source
files count: no logs, ledgers, build output, vendored code, lock files,
databases or files over 1 MB.

### Agents you no longer use

`aeon agents set NAME --retired yes` leaves an agent out of the pace
and quota rows and the profile. Its runs stay in every report. `--retired no` brings it
back.

### Files of a report

`aeon report NAME build` writes `reports/NAME/DATE.json` under the state dir,
and `DATE.html` for a report that has a page, and prints the paths. DATE is
`--day` or the report's own date. If `hourly` cannot make its page, an
existing `reports/DATE.html` is copied. An MCP client reads the same files
([MCP reference](../../skill/references/mcp.md)).

## `aeon history --json [--days N]`

The window includes today in UTC and defaults to 30 days (1 through 30).
History reads the state dir: it replays `records/*.jsonl` in filename order
and takes matching dated market snapshots from `market/archive/` or
`market/prices.json`. No refresh or network access is needed. A state dir
nothing was recorded in yet gives no days. The runs in `events.jsonl` count
too. A landing counts on the UTC day it landed, or on the day its run ended
when the record has no time.

Set `AEON_HISTORY_DIR` to choose another state dir. The default is `.aeon`
under LOCALAPPDATA on Windows or HOME elsewhere. In that directory, optional
`history.json` can contain

```json
{
  "agents": {
    "Meter": {"billing":"api", "spend_cap_usd":5},
    "Plan": {"billing":"plan", "monthly_usd":52, "quota_cap_points":15}
  },
  "git": {
    "executable":"<absolute trusted Git executable>",
    "trees":["<absolute trusted local repository root>"],
    "authors":{"<address of a commit's author>":"Claude"}
  }
}
```

Use main worktrees with their own trusted .git directories. Omit the git
section to leave line counts unknown. History reads local main, credits each
commit [as the reports do](#whose-a-commit-is) and counts added plus removed
lines by commit date. A commit of nobody is in no row. Tasks are
distinct IDs with a landed outcome, grouped by run end date. All completed
attempts contribute spend, including retries. End cost_usd takes precedence
over the matching agent and run balance. Plan estimates multiply monthly USD
by 12/52 and the fraction of weekly quota used. Probe changes count on the
later observation day within the same reset. Daily caps flag at or above the
limit. Rates and caps apply across the selected window.

Unknown costs, missing comparisons and zero divisors give null. The market
multiple compares observed cost scaled to two million tokens at the actual
input/output mix with the market standard of one million each way.

The locked history.jsonl journal appends changed daily aggregates only.
The last complete record for a date wins. A torn tail is discarded and
reported as torn_line_dropped. At 16 MiB archive the journal locally and
rerun to rebuild from the same source files, settings and local main.

## `aeon mcp [--root DIR]`

A Model Context Protocol server over stdio only: no port is
ever opened, the client starts the process itself. Messages are
newline-delimited JSON-RPC 2.0 (protocol version 2025-06-18). Methods:
`initialize`, `notifications/initialized`, `ping`, `tools/list`,
`tools/call`, `resources/list`, `resources/read`. Errors: -32700 bad JSON,
-32600 invalid request, -32601 unknown method, -32602 bad params (unknown
tool, unknown or mistyped argument), -32002 unknown resource. Notifications
never get a reply.

Each tool returns one text content item holding JSON. The read-only ledger tools are
`ledger_report` (the document of `ledger report --json`), `ledger_cost` (the
document of `ledger cost --json`, but priced from the stored records.db
without rebuilding it) and `ledger_survival` (stored survival checks per
commit, optional `commit` prefix; git is never run). These tools copy
`ROOT/records.db` into memory and compute there, so the file is never written.
Without a records.db these tools answer `isError: true` with
`{"error": "...missing; run aeon ledger build first"}`. Report tools and
`report://` resources are described under `aeon report`. See the [MCP reference](../../skill/references/mcp.md) for client configuration.

`flag_runs`, `strike_runs`, `unstrike_runs`, `stop_run`, `dispatch`, `event`, `agents_add`, `agents_set` and
`agents_remove` request or make a change; every other tool only reads.
`stop_run` takes a required string `run_id`
and requests a stop via `aeon stop RUN-ID`, for a run under ROOT/logs or one that ROOT/events.jsonl
knows elsewhere. It waits for the wrapper's acknowledgement and never starts a
run. A run whose wrapper is gone has the rest of its own tree ended. Success returns
`{"run_id":"RUN-ID","stopped":true}`. Refusals return `isError: true` with
the same error message as the CLI.

Agent tools, also read-only, reading ROOT without a subprocess:
`agent_status` (the rows of `runs --json --root ROOT/logs` grouped by agent:
counts per state and the running, quiet or stalled runs; optional `agent`),
`agent_runs` (run records from ROOT/records/*.jsonl; optional `agent`, `task`,
`since` RFC 3339), `queues` (the state dir's tasks/ rows: `<Agent>.json` queued,
`<Agent>.started.json` started, running when `<Agent>.<task>.pid` exists;
optional `agent`, `state`; rows that are not objects and files that are not a
JSON list are left out and named under `skipped`), `profile` (the document of `profile --json`;
optional `agent`) and `market` (basket, `standard_price_per_task` and each
source's fetched date from ROOT/market/prices.json; never fetches).
`quota` returns the latest stored reading per agent and window from
`ROOT/records/*.jsonl` and `ROOT/records.db` in the `aeon quota --json` format
(optional `agent`).
Run the CLI to refresh readings from local logs.
Agent filters ignore case; a filter that matches nothing gives an empty list.
`aeon::mcp::serve(root, reader, writer)` runs the same loop over any
reader and writer.

## Export

`aeon export --brief FILE` writes an efficiency snapshot.

See the [efficiency snapshot format](../BRIEF-EXPORT.md).
