# Aeon supervision (schema 1)

```text
aeon runs --json [--root DIR] [--policy FILE]
aeon watch --json [--root DIR] [--policy FILE]
aeon stop RUN_ID [--root DIR]
```

Use a private, trusted logs directory (default `logs` under the current
directory). Give each run a unique ID and its own directory under that root.
Discovery includes the root itself and recursively looks for regular
`actions.jsonl` files. Retention determines how far back the listing goes.
Anyone able to write the log directory can request a stop or change evidence.

## Snapshot

`runs` prints one array with a row for each run, ordered by log directory, on
one line. For example,

```json
[{"schema":1,"agent":"fixture","task":"T262","run_id":"a","state":"running","elapsed_ms":2500,"paused_ms":0,"running_ms":2500,"process_count":2,"cpu_ms":43,"peak_memory":8192,"exit_code":null,"last_progress":"2026-12-16T10:00:02.400Z","flags":["network"],"flag_details":[{"schema":1,"event":"flag","ts":"2026-12-16T10:00:01.000Z","run_id":"a","agent":"fixture","task":"T262","flag":"network","kind":"network","evidence":{"line":4,"type":"net"}}]},
 {"schema":1,"agent":"fixture","task":"T262","run_id":"b","state":"stopped","elapsed_ms":550,"paused_ms":0,"running_ms":550,"process_count":1,"cpu_ms":5,"peak_memory":4096,"exit_code":143,"last_progress":"2026-12-16T09:00:00.500Z","flags":["stopped"],"flag_details":[{"schema":1,"event":"flag","ts":"2026-12-16T09:00:00.550Z","run_id":"b","agent":"fixture","task":"T262","flag":"stopped","kind":"stopped","evidence":{"source":"actions.jsonl","run_id":"b"}}],"requested_by":"aeon stop (pid 4711)","stop_outcome":"graceful"}]
```

`elapsed_ms` is the real time of a run. `paused_ms` is the part of it in
which the run was paused or frozen, the pause of now included, and
`running_ms` is the rest: it stands still while a run is paused. A run that
still waits for its start has only paused time. `cpu_ms` is the CPU time of
its processes.

| `state` | The run |
| --- | --- |
| `running` | makes progress |
| `quiet` | has made none for ten minutes |
| `paused` | is paused, or waits for a pause to end before it starts |
| `stalled` | has made none for 30 minutes or is over its hard cap, or was stopped for that |
| `stopped` | ended because it was asked to |
| `closed` | ended |
| `finished-unreviewed` | ended with exit code 0 two hours ago or more, and has no verdict |
| `lost` | has no end, but nothing carries it any more |

A pause does not count as time without progress. Elapsed time runs from the
start until now, or is the final duration. Process count is distinct observed
start PIDs over the run. CPU milliseconds and peak bytes come from the latest
sample or final resources, or are null before observation. Exit code is null
until the end and when the command did not start. `requested_by` and
`stop_outcome` are there only when `aeon stop` or `aeon signal` asked for the
end.

`flags` names what the [policy](#policy) and the end of the run show
(`timed_out`, `stopped`, `all_model_calls_failed`, and `review_required` for an
agent on probation). `flag_details` has the evidence for each. `line` counts the
lines of the log. A flag that is new is also added to `flags.jsonl` in the log
directory, as the row it has here.

A log or directory that cannot be read is named on stderr and left out; the
others are listed all the same.

A run that is lost, orphan, leftover or stalled has `zombie`: `condition`,
`why`, `age_ms`, `resident_bytes` (null without a process) and `processes`
(`pid`, `name`, `resident_bytes`). The `state` of a lost run is `lost`. Runs in
such a condition that `events.jsonl` knows outside DIR come after the others.
[LIVE-FEED.md](LIVE-FEED.md) says how each is told.

## Stream

`watch` looks at the logs every 200 ms, new ones too. It prints one row for each
run at first, then one whenever the state of a run changes or its quota flag
does. The row is that of `runs` without `flag_details` and `zombie`:

```json
{"schema":1,"agent":"fixture","task":"T262","run_id":"a","state":"quiet","elapsed_ms":602500,"paused_ms":0,"running_ms":602500,"process_count":2,"cpu_ms":43,"peak_memory":8192,"exit_code":null,"last_progress":"2026-12-16T10:00:02.400Z","flags":["network"]}
```

New flags go into `flags.jsonl` as with `runs`. A run whose processes are gone
keeps its last state here; `runs` tells that it is lost. Stop watching with
Ctrl-C.

A line without its newline waits for it. Lines that are no valid JSON or longer
than 1 MiB are skipped. A log that was begun again, which its first line or its
length shows, is read from the start.

## Policy

Pass a UTF-8 JSON object up to 64 KiB. Omitted checks are disabled. The
policy is read once at startup. Unknown keys or invalid types cause an error.

```json
{
  "forbidden_commands": ["curl", "git push"],
  "no_network_agents": ["fixture"],
  "idle_minutes": 5,
  "max_duration_minutes": 60,
  "spend_cap_usd": 2.5,
  "quota_cap_points": 10
}
```

* `forbidden_command` matches a start or proc_start executable basename
  (optional .exe) or a command prefix ending at whitespace or end of line.
  Matching ignores ASCII case. Shell contents are not parsed.
* `network` requires a net action and an exact agent name in the list.
* `outside_worktree` checks file actions with op `write` against start.cwd
  whenever recorded, even without a policy file. Launch from the worktree
  root. Paths are lexical, relative to cwd, with no symlink resolution.
  Both file and net checks need collector events. Baseline runs supply neither.
* `no_output` compares the latest sample output time, nonempty stdout/stderr
  log modification times and start time against now or the end of the run.
  It fires at the specified number of whole minutes of silence.
* `duration_cap` fires strictly over the configured whole minutes.
* `spend_cap` fires when the costs in the log (`cost_usd` of `model_call`,
  `spend` and `end` rows, or a `spend_usd` total) are over `spend_cap_usd`. Rows
  that `aeon run` writes itself carry none.
* `quota_cap` fires when the agent's quota rose by more than `quota_cap_points`
  percentage points during the run, by the ledger under the state directory.

These checks report evidence. They do not enforce isolation or stop runs.

## Stop

Only a unique live match with a positive start.control can be stopped.
The client creates the file `.aeon-stop-<control>` in the log directory, which
holds its process number in four bytes, the lowest first. An empty file counts
as well. The wrapper checks its generation-specific path, runs the usual
graceful shutdown with forced cleanup after up to 30 s and records

```json
{"schema":1,"ts":"2026-12-16T10:04:00.000Z","type":"stop","run_id":"a","requested_by":"aeon stop (pid 4711)","outcome":"graceful"}
```

The outcome is `graceful`, `forced_after_grace` or `already_ended`. A run that
still waits for a pause to end is stopped the same way before its command starts.
The client removes its request and succeeds only after seeing stop and a
stopped end, for which it waits five seconds longer than that. Missing, older,
ambiguous or unresponsive wrappers return an error. Of a run that is lost, whose
log has no end though none of its processes lives, `stop` and `signal` say at
once that nothing of it is running any more, also as an error.

When the wrapper is gone (an orphan), or the run ended and processes it
started still live (leftover), `stop` ends those itself. It takes the
processes the log names by number and `started`, and what descends from them,
except what another `aeon run` carries. Descendants the log does not name are
added to it first, with `"found_by":"stop"`. It asks (TERM on Linux, the
run's stop file on Windows), waits up to five seconds, then ends each one,
comparing number and start through the handle or pidfd that ends it. The log
gets a `stop` row with the number of `processes`. A log without `started`
values names no process surely, so the stop is refused.

Without `--root`, `stop` uses the log folder `events.jsonl` names for the
run, else `logs`.
