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
| `task` | string | `--task`. |
| `command` | string | Program and arguments joined with spaces. |
| `argv` | array of strings | Program, then arguments. This is the exact list. |
| `cwd` | string | Working directory of `aeon`. |
| `error_patterns` | array of strings | Patterns used later for `all_model_calls_failed`. |
| `containment` | string | `windows-job`, `windows-tree`, `linux-cgroup`, `linux-pgroup`, or `none` when the command did not start. |

`windows-job` is a job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. `windows-tree` is the fallback when the process cannot be assigned to a new job (a parent job forbids nesting): descendants are found by parent id and stopped individually. `linux-cgroup` is a child of the caller's cgroup v2. `linux-pgroup` is a new process group, used when no cgroup can be created.

## `proc_start` and `proc_exit`

The job, cgroup, or process group is sampled every 500 ms. A process is recorded when it is first seen and when it is no longer seen. The root command is recorded as soon as it is spawned, so a process that exits before the first sample is still present.

| Field | Type | Meaning |
| --- | --- | --- |
| `pid` | number | Process id. |
| `ppid` | number | Parent process id. `0` when it could not be read. |
| `command` | string | OS command line, or the image name when the command line is not readable. |
| `exit_code` | number or null | On `proc_exit` only. The code when this process was waited or its handle reported one. `null` when a descendant was reaped by its parent and the code is not known. |

A short-lived descendant that starts and exits between two samples can be missed. The fixture tests keep descendants alive across a sample.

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

On timeout or Ctrl-C / SIGTERM, `aeon` signals the tree (console Ctrl+Break on Windows, SIGTERM on Linux), waits 750 ms, then kills it (the job, or `cgroup.kill` plus SIGKILL). The exit code of that command is `aeon`'s exit code. A command that cannot be started makes `aeon` exit 127.

Closing the Windows job also kills the tree, including when `aeon` itself is killed. On Linux the direct child is marked to die with `aeon`; a cgroup is removed when `aeon` exits normally. A SIGKILL of `aeon` itself does not run that cleanup.

Stdin is inherited. Stdout is copied to `<log>/stdout.log` and to `aeon`'s stdout. Stderr is copied to `<log>/stderr.log` and to `aeon`'s stderr.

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

For offline replay, pass `run::deep::Session::new(Replay::new(reader))`
as the `EventCollector` to `aeon::run::execute`. The reader supplies
UTF-8 JSONL as in `tests/fixtures/deep/actions.jsonl`. Each record is one
schema 1 file or net event with the required fields below, a positive
32-bit PID and a maximum of 8192 bytes including the newline. Each sample
consumes up to 64 records in order, discarding PIDs outside the observed
tree. The writer stamps the current run ID and timestamp. Invalid records
disable collection. End of input returns no more events.

Implement `run::deep::Collector` with nonblocking start, poll and stop
methods. Poll returns one event or None for an empty queue. Report a
disconnect as an error. The session stops the client on failure or drop.

`ExtensionEvent::file_event`, `ExtensionEvent::net_event`, and `ExtensionEvent::model_call` build the three kinds A1-DEEP and a model adapter will use. `kind` must match `[a-z][a-z0-9_]{0,31}`. Field names use the same rule and must not be `schema`, `ts`, `type`, or `run_id`. Those four are written by `aeon`.

A `model_call` event looks like this:

```json
{"schema":1,"ts":"2021-01-01T00:00:00.000Z","type":"model_call","run_id":"r","model":"name","failed":true,"detail":"quota"}
```

A `file` event has `pid`, `op`, and `path`. A `net` event has `pid`, `proto`, and `remote`. Further fields are allowed when they follow the name rule. This release records none of these unless a collector returns them.

## `aeon run --summary <log>`

Prints one JSON object and exits 0 when `actions.jsonl` can be read.

```json
{"schema":1,"run_id":"r","agent":"Grok","task":"T259","exit_code":3,"duration_ms":1000,"process_count":3,"totals":{"cpu_ms":0,"peak_memory":0,"io_bytes":0},"flags":[]}
```

| Field | Meaning |
| --- | --- |
| `process_count` | Distinct `pid` values on `proc_start` lines. |
| `exit_code` | From the last `end` event, or null. |
| `duration_ms` | From the last `end` event, or null. |
| `totals` | From the last `resources` event. Missing resources are zeros. |
| `flags` | Zero or more of the names below, in this order. |

Flags:

| Flag | When |
| --- | --- |
| `timed_out` | The `end` event has `timed_out: true`. |
| `stopped` | The `end` event has `stopped: true`. |
| `all_model_calls_failed` | `stdout.log` and `stderr.log` together contain at least one non-empty line, and every non-empty line contains an error pattern. Empty output is not a failure. |

Patterns are case-insensitive substrings. The list stored on the `start` event is the list that was in force: the built-in patterns, plus each `--error-pattern`. Summary uses that stored list. Extra `--error-pattern` values on the summary command are added for that print only. The built-in patterns are the phrases in `DEFAULT_ERROR_PATTERNS` (`api error`, `rate limit`, `insufficient_quota`, `too many requests`, and the other entries in that list).

An output log larger than 8 MiB is not flagged. More than 200,000 action lines is an error. A single action line longer than 1 MiB is skipped.

## Limits

Sampling can miss a process that does not live across a 500 ms boundary. Resource totals without a job or cgroup account are only what those samples saw. No network is used.

## Supervision extensions

The start record includes numeric `control`, a per-launch generation for
[supervision](SUPERVISE.md), zero for launch failure. Each periodic
`sample` carries cumulative `cpu_ms`, `peak_memory` in bytes and
`last_output_ms` (Unix milliseconds of the last stdout/stderr read,
zero until first output). Final `resources` remains authoritative.
A wrapper accepting a stop request writes `stop` with the common fields
and sets `stopped` on end. Policy `flag` records exist only in the watch stream.
