# actions.jsonl (schema 1)

`aeon run` appends one JSON object per line to `<log>/actions.jsonl`. The file is UTF-8. Each line is one compact object with no trailing comma. A reader skips a line it cannot parse.

Every object has these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | number | Always `1` for this document. |
| `ts` | string | UTC time, `YYYY-MM-DDTHH:MM:SS.mmmZ`. |
| `type` | string | The event kind below. |
| `run_id` | string | The `--run-id` value. |

Command lines stored by `aeon` are cut at 64 KiB on a character boundary.

## `start`

Written once, after the command has a process tree (or after spawn fails).

| Field | Type | Meaning |
| --- | --- | --- |
| `agent` | string | `--agent`. |
| `role`, `size` | string | `--role` and `--size`. |
| `task` | string | `--task`. |
| `command` | string | Program and arguments joined with spaces. |
| `argv` | array of strings | Program, then arguments. This is the exact list. |
| `cwd` | string | Working directory of `aeon`. |
| `error_patterns` | array of strings | Patterns used later for `all_model_calls_failed`. |
| `containment` | string | `windows-job`, `windows-tree`, `linux-cgroup`, `linux-pgroup`, or `none` when the command did not start. |
| `control` | number | Names this launch for [supervision](SUPERVISE.md); 0 when the command did not start. |
| `probation` | bool | `true` when the agent is on probation, else absent. |
| `wrapper` | object | `pid` and `started` of this `aeon run`. |
| `boot` | string | Which start of the machine `started` counts from (Linux); empty on Windows. |

`windows-job` is a job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. `windows-tree` is the fallback when the process cannot be assigned to a new job (a parent job forbids nesting): descendants are found by parent id and stopped individually. `linux-cgroup` is a child of the caller's cgroup v2. `linux-pgroup` is a new process group, used when no cgroup can be created.

## `proc_start` and `proc_exit`

The job, cgroup, or process group is sampled every 500 ms. A process is recorded when it is first seen and when it is no longer seen. The root command is recorded as soon as it is spawned, so a process that exits before the first sample is still present.

| Field | Type | Meaning |
| --- | --- | --- |
| `pid` | number | Process id. |
| `ppid` | number | Parent process id. `0` when it could not be read. |
| `command` | string | OS command line, or the image name when the command line is not readable. |
| `started` | number | When the process started, in the OS's own count: clock ticks since the machine started on Linux, 100 ns since 1601 on Windows. With `pid` it names one process and no later one. Absent when it could not be read. |
| `found_by` | string | `stop` on a `proc_start` that `aeon stop` added before ending the process. |
| `exit_code` | number or null | On `proc_exit` only. The code when this process was waited or its handle reported one. `null` when a descendant was reaped by its parent and the code is not known. |

A short-lived descendant that starts and exits between two samples can be missed. The fixture tests keep descendants alive across a sample.

## `signal`

Written for each signal the run got, also for one it refused.

| Field | Type | Meaning |
| --- | --- | --- |
| `signal`, `number` | string, number | Its name and number, as `TERM` and 15. |
| `via` | string | How it came: `object`, `pid`, `os` or `marker`. |
| `sender` | object | `pid` and `node` of the sender; null when unknown. |
| `id` | string or null | The id the sender gave it. |
| `action` | string | What it asks for: `stop`, `dump_and_kill`, `kill`, `checkpoint`, `reload`, `pause`, `resume` or `ignore`; `refuse` when it was refused, `drop` when the same one came twice. |
| `outcome` | string | What came of it, as `stopping`, `paused`, `ignored`, or `refused` or `failed` with the reason. |
| `method` | string | On a pause and a resume: how the tree was held or let go. |
| `paused_ms` | number | When a pause ends: how long it was. |

`dump_and_kill` and `checkpoint` add `pids`, `cpu_ms`, `peak_memory`, `last_output_ms`, `state` and `paused` of that moment. `reload` adds the new `role`, `size` and `probation`.

## `waiting` and `pause_heartbeat`

A run that is started during a pause writes `waiting` before its command starts: `message`, `agent`, `task`, and `wrapper` and `boot` as in `start`. While a run is paused it writes `pause_heartbeat` with `at_ms`, the Unix time in milliseconds.

## `output`

Written once, before `resources`. Both fields are absent when they are not known.

| Field | Type | Meaning |
| --- | --- | --- |
| `first_output_ms` | number | Milliseconds from the start until the first output. |
| `output_tokens` | number | Output tokens, where a benchmark's agent reported them. |

## `model_call`

One for each model call that the agent's own output tells of, written when the command has ended.

| Field | Type | Meaning |
| --- | --- | --- |
| `provider` | string | Whose output format told of it. |
| `model` | string or null | The model. |
| `tokens_in`, `tokens_out` | number or null | Its tokens. |
| `status` | string | `success` or `failed`. |

A collector can write `model_call`, too. An event without `status` counts as failed when `failed` is `true`.

## `resources`

Written once, just before `end`. Totals cover the whole tree, including processes that have already exited when the OS still accounts for them (a Windows job, or a Linux cgroup's `cpu.stat`, `memory.peak`, and `io.stat`). Without those files the totals are the high-water marks of what the 500 ms samples observed.

| Field | Type | Meaning |
| --- | --- | --- |
| `cpu_ms` | number | User plus kernel time, in milliseconds. |
| `peak_memory` | number | Peak resident memory of the tree, in bytes. |
| `io_bytes` | number | Bytes read, written, and otherwise transferred. |

## `end`

| Field | Type | Meaning |
| --- | --- | --- |
| `exit_code` | number or null | The command's exit code. `null` when the command failed to start. |
| `duration_ms` | number | Milliseconds from just before spawn until the tree stopped. |
| `timed_out` | bool | `--timeout` elapsed and the tree was stopped. |
| `stopped` | bool | Ctrl-C or SIGTERM asked `aeon` to stop the tree. |
| `spawn_error` | string | Present only when the command could not be started. |

On timeout or Ctrl-C / SIGTERM, `aeon` signals the tree (the run's stop file on Windows, SIGTERM on Linux), waits up to 30 s, then kills it (the job, or `cgroup.kill` plus SIGKILL). The exit code of that command is `aeon`'s exit code. A command that cannot be started makes `aeon` exit 127.

When the console window of `aeon` is closed (Windows), the same happens with 2 s in place of 30 s, as Windows ends `aeon` some 5 s later. Signing out or shutting down may end it at once, without an `end` row.

Closing the Windows job also kills the tree, including when `aeon` itself is killed. On Linux the direct child is marked to die with `aeon`; a cgroup is removed when `aeon` exits normally. A SIGKILL of `aeon` itself does not run that cleanup.

A pipe or file on the stdin of `aeon` is passed on; a terminal is not, and the command gets an empty stdin. Stdout is copied to `<log>/stdout.log` and to `aeon`'s stdout. Stderr is copied to `<log>/stderr.log` and to `aeon`'s stderr. What looks like a secret is written as `[redacted]`, in all of them but a terminal. This is a net with holes, not a guarantee: [Secrets in run logs](manual/runs.md#secrets-in-run-logs-aeon-log---scrub) says what it cannot see.

## Collector events

Deep collection defaults to off. Check it with `aeon deep status`.
`aeon deep start` arms one request for the next local `aeon run` by
this user. It covers file paths and network endpoints in that process tree.
`aeon deep stop` cancels a pending request or signals the active client
to detach on its next sample. The state directory is `.aeon-deep` under
LOCALAPPDATA on Windows or HOME on Linux. It holds only empty markers
and a nonblocking file lock. A stale running marker cannot enable collection.

On Windows, an armed run checks its current token before launching a
short-lived ETW helper. Without elevation it reports `ETW needs admin`
once and continues baseline monitoring. No prompt, service or stored grant
is involved. Start again explicitly to retry. Other platforms without a
native collector report it as unavailable and continue baseline monitoring.

The Windows helper owns a real-time session. Kernel-Process invalidates
file mappings on process turnover. Kernel-File reports open requests and
writes with a known file object for the same PID. TCPIP reports TCP connect
requests (IPv4 or IPv6). These events indicate attempts, not completion.
The providers are system-wide. The helper filters to sampled tree PIDs
before sending schema-1 rows on a private pipe. The sampler checks membership
again. Unknown versions, unresolved writes and activity between samples
can be missed. Queue overflow and ETW buffer loss produce warnings.
Closing the control pipe stops only the helper's own trace.

`tests/fixtures/deep/windows.etw` is a synthetic text replay of the Windows
record layout. Rows contain provider GUID in hex, decimal event ID, version,
header PID, header flags and hex payload. A scope row holds the little-endian
PID count and IDs. Error rows hold decimal Windows status codes.

On Linux an armed run starts `/usr/libexec/aeon-deep` at the first
sample. The helper needs effective CAP_BPF, tracing rights (typically
CAP_PERFMON), kernel BTF, ring buffers and the listed hooks. No grant is
requested or stored by aeon. A missing helper, denied capability, failed
attach, event loss or disconnect leaves normal /proc sampling running.
Start again explicitly to retry.

Build the optional Linux executable with `make -C linux-deep` using
Clang with a BPF backend, bpftool, a C compiler and system libbpf 1.x
(BSD-2-Clause option). The build generates a CO-RE skeleton under
`target/linux-deep`. A trusted administrator can deploy the resulting
`aeon-deep` at the fixed path. Keep it administrator-owned and restrict
execution to authorized users. The UI and monitored command need no
additional privileges. No daemon or Cargo dependency is required.

The helper checks real UID and ancestry up to 32 levels under the
supervisor's direct child. It sends bounded datagrams over a private socket
and detaches on control-pipe EOF. Use the host PID namespace. The client
accepts sampled tree PIDs only, including the preceding sample for exits.
Activity before attach, between samples for an unseen PID, after
reparenting or still queued at shutdown can be missed.

| Action | Linux source and meaning |
| --- | --- |
| `kernel_exec`, `kernel_exit` | sched exec and thread-group leader exit, with PID and short `comm`. Sampled process counts remain unchanged. |
| `file` | `open` gives the openat argument up to 254 bytes. Longer names are skipped. `write` gives the vfs_write dentry basename. |
| `net` | security_socket_connect gives a numeric TCP or UDP IPv4/IPv6 peer. |

File and connect hooks report attempts. They collect no payloads or byte
counts. Invalid UTF-8 is replaced. Linux packet fixtures in
`tests/fixtures/deep/linux.*` use one datagram per line and blank lines
between samples. Live packet boundaries come from the socket.


Implement `run::deep::Collector` with nonblocking start, poll and stop
methods. Poll returns one event or None for an empty queue. Report a
disconnect as an error. The session stops the client on failure or drop.

`ExtensionEvent::file_event` and `ExtensionEvent::net_event` build the two kinds that deep collection adds. `kind` must match `[a-z][a-z0-9_]{0,31}`. Field names use the same rule and must not be `schema`, `ts`, `type`, or `run_id`. Those four are written by `aeon`.

## `model_call`

`aeon run` reads the output of the CLIs it knows for the model calls in it:

```json
{"schema":1,"ts":"2021-01-01T00:00:00.000Z","type":"model_call","run_id":"r","provider":"codex","model":"name","tokens_in":1200,"tokens_out":80,"status":"success"}
```

`status` is `success` or `failed`. `model` and the tokens are null where the output does not say them. Older logs have a boolean `failed` in place of `status`.

## `file` and `net`

A `file` event has `pid`, `op`, and `path`. A `net` event has `pid`, `proto`, and `remote`. Further fields are allowed when they follow the name rule. Only [deep collection](#collector-events) records them.

## `aeon run --summary <log>`

Prints one JSON object and exits 0 when `actions.jsonl` can be read.

```json
{"schema":1,"run_id":"r","agent":"Grok","task":"T259","exit_code":3,"duration_ms":1000,"process_count":3,"totals":{"cpu_ms":0,"peak_memory":0,"io_bytes":0,"model_calls":2,"failed_model_calls":0,"tokens_in":1200,"tokens_out":80},"flags":[]}
```

| Field | Meaning |
| --- | --- |
| `process_count` | Distinct `pid` values on `proc_start` lines. |
| `exit_code` | From the last `end` event, or null. |
| `duration_ms` | From the last `end` event, or null. |
| `totals` | From the last `resources` event, zeros without one, and the sums of the `model_call` events. The tokens are null when a call does not say them. |
| `flags` | Zero or more of the names below, in this order. |

Flags:

| Flag | When |
| --- | --- |
| `timed_out` | The `end` event has `timed_out: true`. |
| `stopped` | The `end` event has `stopped: true`. |
| `all_model_calls_failed` | Every `model_call` event is a failed one. Without such events: `stdout.log` and `stderr.log` together contain at least one non-empty line, and every non-empty line contains an error pattern. Empty output is not a failure. |

Patterns are case-insensitive substrings. The list stored on the `start` event is the list that was in force: the built-in patterns, plus each `--error-pattern`. Summary uses that stored list. Extra `--error-pattern` values on the summary command are added for that print only. The built-in patterns are the phrases in `DEFAULT_ERROR_PATTERNS` (`api error`, `rate limit`, `insufficient_quota`, `too many requests`, and the other entries in that list).

An output log larger than 8 MiB is not flagged. `reason` is there when the watchdog stopped the run, and says why. A single action line longer than 1 MiB is skipped.

## Limits

Sampling can miss a process that does not live across a 500 ms boundary. Resource totals without a job or cgroup account are only what those samples saw. No network is used.

## Rows for supervision

[Supervision](SUPERVISE.md) reads these while the run lives:

| `type` | Written | Fields |
| --- | --- | --- |
| `waiting` | when a pause holds the run before its command starts | `message`, `agent`, `task`, `control`, `wrapper`, `boot` |
| `sample` | every 500 ms | `cpu_ms` and `peak_memory` so far, `last_output_ms` (Unix milliseconds of the last output, 0 before the first), `last_progress`, `state` |
| `signal` | when a control signal came | `signal`, `number`, `via`, `sender` (`pid`, `node`), `id` of the request, `action`, `outcome`; `method`, `paused_ms` and more where they apply |
| `stop` | when a request to stop was carried out | `requested_by`, `outcome` |
| `output` | before `resources` | `first_output_ms` since the start, `output_tokens`, each where known |

The final `resources` row remains authoritative. The flags of a policy are not in this file but in `flags.jsonl` beside it.
