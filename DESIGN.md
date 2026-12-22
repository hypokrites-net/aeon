# Aeon · T189 design for review

This is the design as proposed before 1.0, kept for its reasons. Where it
speaks of planning files, the built program differs: Aeon reads its own state
dir only. [README.md](README.md) and [docs](docs/) describe what was built.

Aeon is a standalone Rust terminal monitor for Windows and Linux. Open it
mid-run to see which agent is busy, where its children connect, which worktree
is changing and how much context remains. The ordinary user can always open
the dashboard. Visibility depends on OS permissions and available records.
The monitor view launches no agent, and needs no injected wrapper, proxy,
packet contents, API requests, credential access, repository writes or
listening ports. A separate `aeon run` subcommand launches one command and
records its process tree; it is not the monitor.

**Routing proposal.** Route observations to the responsible agent. For
example, a compiler's socket belongs under the CLI that spawned it. Show a
request alongside a connection only with an explicit correlation ID in
available metadata. One TLS connection may serve many requests, and a shared
proxy may hide the final destination. Never infer request counts from sockets.
Choosing a cheaper agent with capacity would require a separate decision and
an active dispatcher outside this release.

## From a process to an agent

One unprivileged collector samples every second. OS adapters produce bounded
snapshots and optional timestamped events. A single reducer joins process
lifetimes, worktrees, sessions and planning runs, then publishes immutable
frames to the UI and minute summaries to history. Use monotonic time for
deltas and UTC for joins, with local dates for reports. Keep source, sample
time and coverage per field. Show missing as “—”, stale with age, suspected
associations as “inferred” and dropped samples as gaps. Zero needs evidence.

Key processes by boot, PID and creation time (Linux start ticks, Windows
creation FILETIME). Validate parent age and lifetime before linking. Reject
cycles and discard deltas on PID reuse. Retain known ownership after a parent
exits until its last child exits. An unseen parent leaves an orphan unassigned.
Do not merge two instances merely because they use the same directory.

Match exact executable names (including Windows suffixes) and known entry
scripts in the executable position of a parsed command line. Collapse a shim
and its direct implementation into one root. A separate nested agent takes
its own subtree. Assign each process once to the nearest root, including
shells, build tools and language servers. Leave shared services separate.

| Root | Recognition evidence | Read-only usage adapter candidates |
| --- | --- | --- |
| Claude Code | claude or Node launching the Claude Code CLI package | Claude project session JSONL, assistant message usage and cache counters |
| Codex | codex, its CLI package launcher or matching native child | Codex sessions rollout JSONL, token_count totals, last usage and model window |
| Grok | grok or verified Grok Build launcher | Grok Build local session or dispatch usage summary, only for verified formats |
| Gemini-AG | agy or confirmed Antigravity CLI launcher | agy session summaries when exposed, planning probes for quota only |
| Gemini CLI | gemini or its CLI package under Node | Gemini project chat records with per-message token fields |
| Other | select any visible PID tree or configure exact image and optional directory | OS metrics alone unless a compatible local record is explicitly mapped |

Use the working directory to resolve a configured project, linked worktree
and possible session. Linux reads proc exe, cmdline and cwd. Windows uses
the image path plus accessible process metadata such as Win32_Process
CommandLine. Toolhelp alone supplies neither argv nor cwd. Prefer an explicit
worktree argument, known dispatch mapping, session cwd or observed write on
Windows. Leave cwd unknown when unavailable. A generic node process in a
project or an agent name inside a prompt is insufficient. Discard raw argv
after matching. Support manual assignment for ambiguous roots.

Join by recorded PID with matching lifetime, session ID or explicit run ID
first. A unique family, worktree and overlapping time match is tentative.
On conflict show separate records and exclude speculative joins from totals.
Use the same rule for previous sessions discovered at startup.

## One launched command (T259)

`aeon run` is separate from the monitor. It launches exactly one command and contains its
process tree: a Windows job object, or a descendant walk when a parent job forbids nesting; a
Linux cgroup v2 child when the current cgroup is writable, otherwise a process group. It samples
the tree every 500 ms and appends `proc_start`, `proc_exit`, `resources` and `end` records to
`actions.jsonl` (docs/ACTIONS.md). Timeout, Ctrl-C and SIGTERM stop the tree gracefully, wait
750 ms, then kill it. The command's exit code is `aeon run`'s exit code; a command that cannot
start exits 127. `--summary` prints one JSON object over the same file.

## Baseline sampling

| Metric | Linux, psutil-style proc reads | Windows, ordinary process handles |
| --- | --- | --- |
| Tree and CPU | PID stat parent, start, user and system ticks, host proc stat | Toolhelp process snapshot, OpenProcess with minimum query rights, GetProcessTimes and host GetSystemTimes |
| Resident memory | status VmRSS or statm resident pages | GetProcessMemoryInfo working set where allowed |
| Open resources | count fd entries, classify accessible links by type | GetProcessHandleCount for all object types, file names generally unavailable |
| Remote endpoints | join socket fd inodes to tcp, tcp6, udp and udp6 tables in the visible network namespace | GetExtendedTcpTable owner PID rows for IPv4 and IPv6, GetExtendedUdpTable for local binds |

Sum live gauges and valid per-process CPU deltas once per tree. Divide CPU
seconds by elapsed seconds for core equivalents and by logical CPU count
again for host share. Host busy derives independently from non-idle deltas
(Windows kernel time includes idle). Exclude waited-child counters. Two cores
busy on eight equal 25% of the host. Summed resident sets can duplicate shared
pages. Handles include non-files. Show partial totals with visible/known
counts on access denial. Polling misses short-lived children and sockets.

Show protocol, local and remote IP:port, state and owner. Use a hostname
only from an explicit local mapping or correlated metadata. No DNS lookups.
Unconnected UDP may have no peer. Deduplicate inherited sockets and flag
cross-root sharing. Track tuple and lifetime with socket identity when
available. Break continuity on a gap or reuse. Baseline tables provide no
reliable per-flow byte totals. Display unknown unless a readable per-socket
counter exists, never allocate interface traffic by guesswork.

## Deep collection is off by default

Only an explicit enable action requests root on Linux or administrator on
Windows. Explain scope first. The user grants elevation personally through
the OS prompt for a short-lived helper scoped to the monitoring session.
Never assume a grant, persist it, read or store credentials, install a
service or elevate the UI. Refusal, unavailable prompt over SSH, missing
features or helper failure leaves baseline running with a reason and no
automatic reprompt. A retry needs another explicit action.

* Linux uses CO-RE with libbpf and kernel BTF. Check actual attach rights
  (CAP_BPF plus hook-dependent privileges such as CAP_PERFMON, or root).
  Observe fork, exec and exit, file writes and socket lifecycle. Where
  supported, pair send/receive entry and return and count successful bytes
  by socket and process. Exclude errors and avoid counting nested hooks twice.
* Windows uses an owned real-time ETW session with kernel process, file I/O
  and network providers. Some require admin. Decode by provider and version,
  using event payload owner, file object/name mappings and TCP/UDP endpoint,
  direction and transfer size. Unresolved asynchronous events stay unattributed.
  Never reconfigure another trace.

Both add short-lived activity, stronger writer evidence and directional
bytes since observation. Label byte semantics by source, as transport events
can differ from application transfers. Never add sampled and event counts
for the same interval. Mark event loss and restart affected baselines.
Use a bounded local pipe restricted to the caller, fixed message types and
length checks. Filter to the caller's monitored trees before delivery.
No arbitrary commands, raw buffers or unrestricted file reads in the helper.
On disable, disconnect or exit, detach probes and stop owned tracing.

## Work, context and value

**Lines.** Discover allowed local worktrees by Git metadata, including
linked checkout pointers. Track the canonical common repository and separate
worktree identities. Recheck on HEAD/index changes and dirty file metadata
or write events, debounced to at most once per five seconds per active tree.
Read Git diff numstat against HEAD for staged plus unstaged tracked changes
as one snapshot. Handle unborn HEAD against the empty tree. Flag untracked
files separately. Use NUL-safe paths, skip binary markers and count rename
edits once. Disable optional locks, external diff, text conversion, filters,
hooks, lazy fetching and submodule traversal. Skip unsafe repositories if
read-only offline operation cannot be guaranteed.

Record initial dirt separately. A changing diff is a net snapshot, never
sum it across refreshes. Show concurrent writers as shared even when write
events identify both. Reset on checkout or commit. Track committed branch
work separately using Git log numstat and parsed Coded-By trailers. For
landed counts scan local main by commit date, deduplicate by repository and
commit ID across trees and rebuild affected windows on ref rewrites. Never
add branch or live counts to main. Surface missing or conflicting credit.
For T185 compatibility apply planning/tools/brief.py landed_lines rules,
including its default Claude credit for absent trailers, test-path classifier
and exclusions for lockfiles, vendor trees, binaries and planning artifacts.
Label default credit separately from observed ownership.

**Session usage.** Tail only approved CLI session locations read-only.
Gate each adapter on versioned fixtures. Extract allowlisted numeric metadata
and IDs only. Deduplicate by session and message/event ID, difference
cumulative counters within one epoch and restart on reset. Never sum last
usage with its cumulative total. Normalize fresh input, cache reads/writes
and output according to the source schema. Display context used / window
only for a reported current occupancy or a clearly labelled latest-request
estimate with a known limit. Compaction can lower occupancy. Lifetime spend
and weekly quota cannot supply it. Unsupported formats leave fields unknown.

**Ledger.** Stream planning/ledger/*.jsonl across manifest boundaries.
Join start/end and Claude task-start/task-end by run_id, apply correction
records in order and use the latest verdict separately from outcome.
Preserve check status, fix_of links and probe reset periods. An exit success
alone proves neither acceptance nor landing. Use corrected end tokens.in
and tokens.out for brief totals, counting cached input once. Session data
can fill a labelled live estimate but never duplicate or silently replace
ledger numbers. Reconcile late events by replacing affected aggregates.
For all tails retain file identity and offset, defer incomplete final lines,
rescan on rotation/truncation and skip malformed or oversized records with
a visible count. Stream large records with bounded depth and field sizes.

**History proposal.** One writer per user, owner-only local state directory.
Use a preallocated 16 MiB ring of checksummed, versioned minute and daily
records, including indexes. Reserve 4 MiB for up to 30 days of daily totals,
12 MiB for recent minutes. Evict oldest within each partition on either
limit. Cap export and replacement together at 2 MiB. On torn writes skip
invalid generations and flag gaps. Target 32 MiB resident for baseline,
budget 8 MiB for queues and recent frames within that target, stream scans
and shrink caches first under tighter host limits. Bound helper buffers
separately at 4 MiB. Report overflow and slow polling under pressure.
Persist only aggregate counters, time buckets, agent labels, coverage and
rate versions. Keep paths, peers, prompts and raw records out of history.
Allow history off and local clearing. Disk errors leave live monitoring up.

Estimate variable cost from complete usage buckets times user-supplied
dated model rates in matching currency and units. Missing rates or plan
billing give unknown marginal cost. Show quota percentage points separately.
Report cost per landed task only with complete coverage and a nonzero divisor.
Lines measure churn, not quality.

**T185 handoff.** Atomically publish an owner-only local JSON snapshot v1
for the morning brief. Include generation time, local zone, window bounds,
source coverage and per-agent numeric rows with null for unavailable values.
Recompute both previous local day and trailing seven complete days from
ledger and Git on rollover and late corrections, even after downtime.
Use history for resource and estimated cost trends. Match brief.py value_metrics
and value_row for runs by end date, landed, retried, dead, land percentage
(all runs), input/output, additions, removals, test additions, median seconds,
weekly probe deltas within resets and total tokens per distinct landed task
and per added plus removed line. Recompute medians and distinct counts over
each full window. Missing inputs or zero denominators yield null. A later
planning reader validates version, dates and completeness and falls back to
its existing calculation on stale, partial or absent export.

## Terminal interaction

Xiu is the primary test terminal. Use standard terminal sequences only,
with no Xiu plug-in dependency. Support Windows Terminal and conhost under
PowerShell or cmd, bash and zsh, tmux, SSH and Linux consoles.

    Aeon   baseline   1s   2 restricted                 / filter
    CPU     host 42%    [====......]    8 logical CPUs
    Agents           CPU host    RSS     FD    Context     In / Out
    > Codex #1          25%    480 MiB   86     41%         12k / 2k
    Network  TCP  192.0.2.1:443   sent —  recv —          established
    Files    86 open   writes inferred     Lines  tree +34 -8
    Tokens   last request 41% estimated    landed today +20 -3

Wide layouts pair CPU and network above the sortable agent table and
files, lines and tokens below. Selection scopes all detail panes. Tab cycles
panes, arrows move, s cycles sort, / filters, Enter expands tree, evidence,
history and coverage, Esc backs out, d requests deep mode, q quits. Mouse
selection and scrolling are optional. Keep selection stable across refreshes.

Detect TTY, VT availability, terminal size, TERM/COLORTERM, NO_COLOR and
UTF-8 locale. Offer overrides for uncertain glyph support. Step down from
true colour to 256, 16 and monochrome, braille to blocks to ASCII. Resize
to one pane with tabs, then single-line summaries. Plain snapshots for
redirected output, dumb terminals or unavailable VT. Strip control sequences
from all labels, clip by cell width and restore terminal modes on exit.

## Stack and verification

Rust, own work BSD-3-Clause (0BSD before 1.0.0a). Prefer std, small OS adapters and a terminal
backend such as crossterm (MIT). Select **BSD-2-Clause** for dual-licensed
[libbpf](https://github.com/libbpf/libbpf/blob/master/LICENSE), retain notices
and audit individual files, bindings, generated headers and transitive
dependencies before adoption. No GPL, LGPL, AGPL, MPL, CC-BY-SA, OFL or
other restricted material in-tree. Avoid GPL-only BPF helpers and programs
requiring incompatible terms. Omit unsupported hooks. Pin reviewed releases
and build locked. No dependencies added by this design. No ports.

Platform references include [Linux capabilities](https://man7.org/linux/man-pages/man7/capabilities.7.html)
and [Windows TCP ownership tables](https://learn.microsoft.com/en-us/windows/win32/api/iphlpapi/nf-iphlpapi-getextendedtcptable).

Tests run in-process with synthetic data, a fake clock and
memory-backed readers and terminal. No live network, prompts,
real user logs or elevated tracing. Replay production parsers and reducers.
The `aeon run` tests (tests/run.rs) are the exception: they drive the built
binary against fixture processes that start, fork and hang, then read the logs
it wrote. For every fix undo the fix alone and require the regression test to
fail. No test-specific pass paths.

| Fixture | Required observation |
| --- | --- |
| proc trees and Toolhelp snapshots | PID reuse breaks deltas, nested roots count once, denied handles remain unknown |
| socket tables, ETW and eBPF event streams | IPv6 ports decode correctly, shared sockets stay shared, failed sends add nothing, drops mark gaps |
| refused grant, helper disconnect | baseline continues without another prompt |
| Git numstat and ledger replay | dirty baseline, repeated scans, late corrections, missing trailers and duplicate checkouts preserve expected counts |
| CLI records and history | compaction lowers context, rotation avoids duplicates, corrupt slots and full rings stay bounded |
| T185 golden rows | reset boundaries, missing tokens, repeated tasks and local midnight match planning |
| terminal frames and input | Xiu first, narrow SSH, monochrome console, hostile labels, resize and keyboard-only navigation |
| run binary and fixture processes | timeout kills the tree, exit code and stdio pass through, summary matches the log |

## Dispatch after review

Each row is one task in one repository. Include the associated fixtures
and undo check in each implementation task.

| Order | Repository | Area and completion check |
| --- | --- | --- |
| 1 | aeon | Core reducer and recognition, replay nested agents and PID reuse |
| 2 | aeon | Linux baseline, derive tree metrics and socket owners from proc fixtures |
| 3 | aeon | Windows baseline, match equivalent snapshots and denied access |
| 4 | aeon | Terminal, render all panes and navigate fallback layouts |
| 5 | aeon | Git accounting, separate live, branch and landed counts |
| 6 | aeon | Ledger reader, reconcile corrections, outcomes and probes |
| 7a–7e | aeon | Dispatch one session adapter per listed CLI, prove usage normalization or explicit unsupported status |
| 8 | aeon | History and cost, verify caps, recovery and missing rates |
| 9 | aeon | Brief export, match both T185 windows against golden rows |
| 10 | planning | T185 reader, prove stale export falls back |
| 11 | aeon | Helper lifecycle and pipe, simulate refusal, loss and cleanup |
| 12 | aeon | Linux CO-RE collector, replay writer and transfer events |
| 13 | aeon | Windows ETW collector, replay equivalent events and loss |
