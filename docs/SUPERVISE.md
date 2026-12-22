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

`runs` prints one array, ordered by log directory. For example,

```json
[{"schema":1,"agent":"fixture","task":"T262","run_id":"a","state":"live","elapsed_ms":2500,"process_count":2,"cpu_ms":43,"peak_memory":8192,"exit_code":null,"flags":["network"]},{"schema":1,"agent":"fixture","task":"T262","run_id":"b","state":"ended","elapsed_ms":550,"process_count":1,"cpu_ms":5,"peak_memory":4096,"exit_code":3,"flags":[]}]
```

A start with no end counts as live. An interrupted wrapper can leave a stale
live entry. Elapsed time uses the start UTC timestamp until the final duration
is available. Process count is distinct observed start PIDs over the run.
CPU milliseconds and peak bytes come from the latest sample or final resources,
or are null before observation. Exit code is null while live or if spawn failed.
Flags include wrapper outcomes (`timed_out`, `stopped`, and on completed runs
`all_model_calls_failed` with readable output and stored patterns).

## Stream

`watch` polls every 200 ms. It reads existing history for state, emits
current flags for live runs, then prints new [actions](ACTIONS.md) verbatim,
one JSON object per line, including actions in newly discovered files.
Order is per file. A newly active flag produces a synthetic line like

```json
{"schema":1,"ts":"2026-12-16T10:03:00.000Z","type":"flag","run_id":"a","flag":"no_output"}
```

Flags are evaluated after each file poll and never written back. A cleared
idle flag can fire again. Use a snapshot for current state. Stop watching
with Ctrl-C. Partial lines wait for newline. Invalid or oversized lines
(over 1 MiB) are skipped. Shrinkage or a changed creation time resets the
cursor. Fast rewrites that preserve both can be missed. Limits are 100,000
directory entries and 200,000 parsed actions per file.

## Policy

Pass a UTF-8 JSON object up to 64 KiB. Omitted checks are disabled. The
policy is read once at startup. Unknown keys or invalid types cause an error.

```json
{
  "forbidden_commands": ["curl", "git push"],
  "no_network_agents": ["fixture"],
  "idle_minutes": 5,
  "max_duration_minutes": 60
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

These checks report evidence. They do not enforce isolation or stop runs.

## Stop

Only a unique live match with a positive start.control can be stopped.
The client creates a new empty `.aeon-stop-<control>` file in the log
directory. The wrapper checks its generation-specific path, records

```json
{"schema":1,"ts":"2026-12-16T10:04:00.000Z","type":"stop","run_id":"a"}
```

and runs the usual graceful shutdown with forced cleanup after up to 750 ms.
The client removes its request and succeeds only after seeing stop and a
stopped end within five seconds. Missing, older, ambiguous or unresponsive
wrappers return an error. No PID from a log is signalled.
