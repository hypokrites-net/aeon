# Starting and stopping runs

[Manual](README.md)

See also [supervision](../SUPERVISE.md) and the [quick start](../../README.md#first-steps).

## Contents

- [`aeon run`](#aeon-run)
  - [Runs without a window](#runs-without-a-window)
  - [Why a run failed](#why-a-run-failed)
  - [Secrets in run logs](#secrets-in-run-logs-aeon-log---scrub)
- [Run watchdog](#run-watchdog)
- [Pause and resume](#pause-and-resume)
- [Freeze, halt and priority](#freeze-halt-and-priority)
- [Hibernate and wake](#hibernate-and-wake)
- [Runs without an owner](#runs-without-an-owner)

## `aeon run`

`aeon run` wraps one command so the whole process tree is stopped together and written to one log. On Windows the tree is a job object. On Linux it is a cgroup v2 child when that directory is writable, otherwise a process group. The command's exit code is `aeon`'s exit code. Stdin is passed through. Stdout and stderr are copied to the log and to the matching stream of `aeon`.

```
aeon run --agent NAME --task ID::PROJECT --run-id ID --log DIR [--title TEXT] [--prompt FILE] [--accept COMMAND] [--timeout SECS] [--error-pattern TEXT]... -- COMMAND [ARGS...]
aeon run --summary DIR
```

On Windows a command name may also be a script on `PATH`, such as the
`codex.cmd` that npm installs. Use a fresh log directory for each run. `--prompt FILE` saves the original
brief as `prompt.md` before launch. Pass the brief to the coder separately.
Without `--log` the logs go into a folder with the run's name in `folder` of
`[log]` in your [settings](settings.md#every-setting), where that is set.
After the coder exits, Aeon copies a regular `REPORT.md` from the working
directory if present, even without an acceptance command.

```sh
aeon run --agent coder --task T377::Website --run-id r1 --log logs/r1 --prompt brief.md --accept "cargo test --locked" -- coder brief.md
```

`--accept` runs a trusted command with `bash -c` in the same working directory
after the coder tree stops, even on a nonzero coder exit. Bash must be on PATH:
on Windows install Git for Windows, which has it. Benchmarks need it too, for the
program that stands in for a browser there.
The coder timeout excludes this check. The coder's exit code stays unchanged.
`acceptance.log` starts with
`exit_code=N` followed by combined stdout and stderr (first MiB plus a notice
if truncated). A runner error records 127 and a diagnostic. Without `--accept`,
no check log is written. Keep secrets out of the
brief, report and check output.

The action log and the summary object are specified in [docs/ACTIONS.md](../ACTIONS.md).

### Runs without a window

`aeon run --background ...` takes the same words, starts the run in a process
without a window and returns as soon as it has begun:

```sh
aeon run --background --agent coder --task T377::Website --run-id r1 --log logs/r1 -- coder brief.md
```

It prints the run's ID and nothing else on standard output, so a script can keep
it; notes go to standard error. A run that can't begin, as when its program is not
there, is an error of the command, with the reason. One that a
[pause](#pause-and-resume) holds is there at once and begins when the pause ends. The run has the folder, the arguments, the environment and a piped
input of the command that started it. The environment is handed from process to
process and written nowhere.

Each run is a process of its own. It goes on when the terminal closes, when
`aeon top` is quit, fails or is replaced by another version, and the next
`aeon top` finds it again. Sign out or shut down and it ends like any other run;
so it does on a Linux system set to end all processes of a user who signs out. Where
the program around the command holds everything started in it, such as some job
runners on Windows, the command says that the run may end with that program. With
administrator rights nothing is started in the background, also not with
`--with-rights`.

What it prints is in `stdout.log` and `stderr.log` of its log folder, as for every
run. Each of the two holds at most 64 MiB: when one is full its older half goes, and
its first line says how many bytes are gone, as in `[aeon: dropped 33554490 bytes
before this]`. A tool that names its session only at the start of such a long output
can't be [hibernated](#hibernate-and-wake) any more. Runs with a terminal keep all of
it, as before. To see it as it
comes:

- in `aeon top` the run has a row of its own, and Enter shows the last lines of both
  outputs among its details;
- `aeon log --follow RUN-ID` prints what is there and then what comes, until the run
  ends, and says with which exit code. Ctrl-C ends the following, not the run.
  `--root DIR` names another state dir. It works for runs with a window too.

`aeon stop RUN-ID` or `x` on its row stops it, and `aeon pause`, `aeon resume` and
F9 hold it and let it go on, as they do with every run. Quitting `aeon top` while
such runs go on [asks what becomes of them](screen.md#in-the-background).

### The name of a run

`--title TEXT` says what the run is called, in up to 500 characters, such as
`--title "tide tables"`. Its events in `events.jsonl` keep the name, and
`aeon top` shows it behind the task: in the line of a run that finished, in the
events, in the windows of what landed or failed and in the details. Without one
these show the task alone. A run that had no name can get one later from
`aeon event ... --run-id RUN-ID --title TEXT`; the first name stays. Keys, tokens
and passwords in it are blanked, but don't put any there.

### Why a run failed

At its end `aeon run` writes `record.json` into the log folder and puts the
same into the event log: the model and effort asked for and, where the CLI
says so, used; the CLI and its version (as it prints it, else as the last
`aeon scan` found it); the command line; the time to the first output; the
bytes printed; the number of files changed; the last 2 KB of stdout and
stderr; and the cause with the line it was read from. Tokens, keys and
passwords are blanked in all of it, and the prompt is kept as its path or a
hash, never as its text.

| Cause | Meaning | Whose fault |
| --- | --- | --- |
| `ok` | it did what was asked | |
| `setup` | the command did not start, or the CLI refused its options or sign-in | setup |
| `permission` | a tool was refused, as nobody could be asked | setup |
| `limit` | a rate limit or quota | provider |
| `provider` | the service failed | provider |
| `timeout` | it reached its time limit or stopped making progress | not known |
| `stopped` | it was stopped on request | |
| `interrupted` | it lost its connection after it was paused | not known |
| `lost` | its command vanished while it was paused, or nothing carries the run any more | not known |
| `no change` | it changed nothing where a change was asked | model |
| `failed` | it ended with an error of its own | model |
| `unknown` | nothing kept says why | not known |

Exit code 0 alone is not `ok`: some CLIs exit 0 after a tool was refused.
A review is not asked for a change. An end that a script records with
`aeon record event` gets a cause the same way when it carries `stdout_tail` or
`stderr_tail`.

`aeon run --explain RUN-ID [--root DIR] [--json]` puts this into words, for a
benchmark attempt too. For a run from before Aeon kept these it reads the log
folder where there is one and names the fields that were not kept.
Every signed record of the run has a line that says who signed it, by name
(`Record 412, end: signed by machine · host-6eab64dd`).

A run that ended by `setup`, `permission`, `limit` or `provider` and did not
land says nothing about the model, so no figure counts it. Three such runs of
one agent in a row are one setup problem: `aeon run` says so once, and
`aeon profile --json` lists it under `setup_problems`.

### Secrets in run logs: `aeon log --scrub`

What a command prints passes a filter before `aeon run` or a benchmark writes
it: keys, tokens, passwords, `Authorization:` and `Cookie:` headers, addresses
with a password and private key blocks become `[redacted]` in `stdout.log`,
`stderr.log`, `acceptance.log`, the copies of the brief and of `REPORT.md`, the
record, the events and all that is read from them. So do the values, of six
characters or more, of environment variables with a telling name such as
`..._API_KEY`; Aeon keeps them in memory alone. JSON stays valid. A terminal
shows the output as the command printed it, at once; when the output of
`aeon run` goes to a file or another program, it is filtered as well. An
unfinished line waits for its end for a quarter of a second after its last
byte, and for about a second when more keeps coming.

**This is a net with holes, not a guarantee.** It cannot see a secret that
nothing names and that does not look like one, such as a password in a
sentence; one that is encoded, compressed, spelled in parts or in UTF-16; one
whose first part was printed and followed by a pause before the rest; files the
command writes itself; or what a CLI keeps in its own session files. It also
hides some harmless text, such as long random IDs. So keep secrets away from
agents, and change a key that was printed.

Logs written by an older Aeon are as the command wrote them.
`aeon log --scrub RUN-ID [--root DIR] [--json]` counts what the same filter
finds in the logs of one run, `--all` in those of every run and benchmark known
under the state dir, and names the files. Nothing is changed until you add
`--yes`: then each such file is written anew beside the old one and takes its
place, with its times kept. A run that may still be going on is left as it is,
and so is a file that changed meanwhile; both are named and the exit code is 1.
Logs that `aeon ledger archive` packed, other copies and backups are not looked
at. What was there cannot be brought back.

## Run watchdog

`aeon run` accepts `--role code|review` and `--size small|medium|large`.
The default is code, medium. Hard caps in hours are 2/4/6 for code and
1/2/3 for review, in increasing size order. An explicit `--timeout`
remains a separate deadline.

The supervisor tracks stdout/stderr growth and cumulative tree CPU time.
An adapter can publish cumulative token counts as `{"in":12,"out":4}`
in `tokens.json` in the run log directory. Use a separate directory per run.
Once a minute it samples file paths, sizes and modification times under
the launch directory, skipping symlinks, .git, target and the run logs.
An incomplete scan or one exceeding 100,000 entries contributes no signal.

After 10 minutes without progress it records a quiet note. At 30 minutes
or the hard cap it requests tree shutdown, allowing 30 s before forcing
survivors to stop. The log directory's append-only `ledger.jsonl` records
start, state notes and end. Stalls have exit -1 and wall_s through the
last progress sample. The action log retains actual duration. The end also
has `active_s`: the seconds the run ran, without those in which it was paused
or frozen, and never more than `wall_s`.

`aeon runs --json --root DIR` returns snapshots with UTC `last_progress`.
`aeon watch --json --root DIR` emits one initial row per run, then one
row per state change. Stopped stalls stay stalled for review. Other
completed runs show closed until an exit-zero run goes two hours without
a verdict, when it becomes finished-unreviewed. Append a verdict such as
`{"event":"verdict","run_id":"r1","verdict":"done"}` to that run's
ledger to close it.

## Pause and resume

    aeon pause [DURATION] [--agent NAME | --task ID | RUN-ID] [--json]
    aeon resume [--agent NAME | --task ID | RUN-ID] [--json]

For example, use the first command below to free up the computer for a game.

    aeon pause 50m
    aeon pause 2h --agent Codex
    aeon pause --task T1750
    aeon resume my-run-id --json
    aeon resume

Without a selector, pause covers all `aeon run` wrappers on this computer
sharing the state directory. It also holds new commands before launch.
Dispatch refuses work and MCP tells the orchestrator when to try again.
A selector affects matching runs already registered. A task can include
its project. Use `--json` for the per-run results without prompts.

Give a positive number of seconds (`s`), minutes (`m`) or hours (`h`), up to
a year. Each wrapper resumes its tree at the deadline even if you close the
view or the pause command exits. A pause with a duration holds new commands
for all of it, also after the last run ended. Leave out the duration to wait
for `aeon resume`; such a pause also ends with the last run it held. One that
held no run holds new ones until you resume, or until the computer restarts.
In the live view the key is [F9](#f9-in-the-live-view).

A run that a pause holds before its command starts says which pause it is,
since when, and how to lift it, on stderr and in its `actions.jsonl`:

    Aeon: held by a pause of all runs since 2026-12-24 10:05:12 UTC, until it is resumed; waiting before starting command. To lift it: aeon resume

For a pause of that run alone it says `a pause of this run`, and names the
run in the command that lifts it.

A run pauses with its builds and their children, including processes that
leave the process group. Its watchdog and timeout stop. Aeon writes a
heartbeat to stderr and `actions.jsonl` every five minutes so a watcher
can see the log grow. A separate supervisor's overall time limit still
runs. After a long pause an agent may have lost its connection and may
retry or fail on resume. A failure showing a broken connection is recorded
as `interrupted` and excluded from the agent's failures.

An all-run pause lists sessions started elsewhere with their CPU use and
leaves them running. It offers recognised builds below them separately by
name. Only **y** or **yes** at the command prompt, or Yes in the view's
window, pauses a build. Aeon checks its identity again and skips trees containing
unrecognised processes. A timed outside build uses a temporary Aeon timer.
An unqualified `aeon resume` also releases confirmed builds.

### F9 in the live view

On the row of a run that Aeon started, F9 asks how long to pause that run, or
lets it go on when it is paused. On every other row, and on none, F9 is about
all runs.

Aeon can hold only what was started with `aeon run`. Before it pauses anything
it says how many of the agents that is, and asks:

    Aeon can hold 2 of 10 agents: the ones it started.
    Pause them, and hold new runs?
    > No
      Yes

Where it started none of them it says so, and asks `Hold new runs only?`. No
is the first choice: Enter alone pauses nothing. Up and Down move the mark,
**y** and **n** answer at once, Esc leaves. After Yes a line takes the time,
such as `50m`, `2h` or `90s`; left empty, the pause lasts until you resume.

What came of it is one sentence, which a narrow screen shortens to its line:

    Paused 2 of 10 agents; the other 8 were not started by Aeon. New runs are held. Enter lists them.
    Nothing paused: these 8 agents were not started by Aeon. New runs are held. Enter lists them.

Enter opens the agents in a window, one a line, unless something else is open
that Enter is for. Any other key does what it does elsewhere, and the sentence
leaves; a click only takes the sentence away. Each line says what holds the
agent, or what can be done about it where it runs:

    Codex   T1400    paused
    Claude  T1505    not started by Aeon; stop it where it runs
    Claude  T1505a   inside another session; it stops with that one
    Grok    "notes"  inside the Grok app; only the app can stop it

An agent in a program of its own that Aeon did not start says `F3, then F6
freezes it` where the [Actions](#freeze-halt-and-priority) are on.

While a pause is on, of all runs or of one, the first line of both views says
**PAUSED** and the time left, or `PAUSED until you resume`, also when the pause
holds no run; paused rows say it, too. F9 then reads Resume, except on the row
of a run of Aeon that is not paused itself, where it is about that run. It
says since when the pause is on and what it holds, and asks before it lifts
it; again No is the first choice.

A pause without an end that holds no run and no build does nothing that shows
in the table, and nothing ends it. When the live view starts and finds one, it
asks once whether to keep holding new runs, as soon as nothing else is open.
No, the first choice, lifts the pause; Yes and Esc keep it.

In the classic view a question takes the place of the table, and the last row
says what its keys do.

## Freeze, halt and priority

These are off until they have been tested: F3 and the commands only say so.
Strike stays on `f`, and `aeon stop` ends a run.

The Actions line of `aeon top` and these commands act on one task:

    aeon freeze RUN-ID|TASK
    aeon resume RUN-ID|TASK --root DIR
    aeon halt RUN-ID|TASK
    aeon priority RUN-ID|TASK high|normal|low|idle
    aeon slow RUN-ID|TASK [--cpu PERCENT]
    aeon slow --off RUN-ID|TASK

For these experimental commands a name is taken as a run ID first, then as a task. A task with several runs is
refused with their IDs. `--root DIR` looks in that folder of run logs only.
The view asks before a halt; the command, like `aeon stop`, does not.

- **Freeze** stops the task where it is, and Resume lets it go on. A run of
  `aeon run` is paused by that `aeon run`, as `aeon signal RUN-ID STOP` does,
  and its clocks stand still. Any other task is frozen as a process tree: all
  of it, or nothing when a part refuses. A frozen task says `frozen` and is
  never called stalled. A program frozen in a Linux shell goes to the shell's
  background; after Resume, `fg` brings it back.
- **Halt** asks a run to end and ends what is left after 30 seconds, as
  `aeon stop` does. The run is recorded as stopped on request, which is no
  failure of its model. Another task's processes are asked the same way on
  Linux; on Windows nothing can ask them, so they are ended at once.
- **Priority** sets processor and memory priority together, for the whole
  tree. What the task starts later takes it over as far as the system passes it
  on. A row says its priority when that is not normal. The line that comes
  back names every part that could not be set, and Normal puts back each part.
- **Slow** makes room at once: idle priority, and a cap at 25% of all the
  computer's processors (`--cpu` takes 5 to 90) for the whole tree and what it
  starts later. Full speed takes both back, to the priority there was before,
  from any later Aeon with the same state dir. The row says `slow`; such a task
  is never called stalled. It is not frozen, and its memory has no limit. The
  cap is a job object on Windows, and `cpu.max` of the run's own group on
  Linux; without such a group, or where the system refuses, only the priority
  counts, and the line says so. What a Windows task runs inside WSL is not in
  its tree and keeps its speed; the line says that too. Where going back needs
  a right you lack, the view asks before it slows, and the command warns.

| | Processor | Memory |
| --- | --- | --- |
| Windows | the priority class: above normal, normal, below normal or idle. Never Windows' own "high" or "realtime", which can keep the desktop from its turn. A program started later takes over below normal and idle, not above normal | the memory priority: normal, normal, low or very low. Normal is the highest there is |
| Linux, a run in a group of its own | the group's `cpu.weight`: 400, 100, 25 or 1 | High keeps the memory the run holds now (`memory.low`); Low and Idle raise `oom_score_adj` |
| Linux, else | `nice` of every thread: 5 less, as its parent, 10 more, or 19 | `oom_score_adj`: 200 less, as its parent, 200 more or 500 more |

Low and Idle give memory up first when the computer runs short. They set no
limit, so none makes a run fail while there is memory. On Linux, raising the
processor priority, also back from Low to Normal, needs CAP_SYS_NICE or a
`nice` limit that allows it, and High needs CAP_SYS_RESOURCE for memory; Aeon
says so before you rely on it.

This is the computer's priority, not an order of tasks: Aeon does not choose
work.

What can't be done is refused with the reason. A chat, or an agent inside an
app or a session, shares that one's process, so it can't be frozen, halted or
ranked alone; the app itself never is. An agent inside a run is part of that
run. Just before each act Aeon reads the processes again and touches only the
one it showed, by number and start, and what descends from it: never itself,
nor a tree it runs in, nor another `aeon run` below a session. What a slow task
had before stands in the state dir, `slow/`, until it ends or has it back.

## Hibernate and wake

Freeze and pause stop a task and keep its memory. Hibernate gives the memory
back: the task's processes end, and Aeon keeps what it takes to go on. It is
off until it has been tested, like Freeze: `--list`, `--tools` and `--dry-run`
only read and always answer.

    aeon hibernate RUN-ID|TASK|--agent NAME|--all [DURATION] [--dry-run] [--json]
    aeon hibernate RUN-ID|TASK --trim [--json]
    aeon hibernate --list [--json]
    aeon hibernate --tools [--json]
    aeon wake RUN-ID|TASK|--agent NAME|--all [--json]

In `aeon top`, Hibernate is on the Actions line beside Freeze, and asks first.

**Which tasks can sleep.** A run of `aeon run` whose tool can go on with an
earlier session, when Aeon knows which session that is: the last one the tool
named in its output, else the one on its command line. `aeon hibernate
--tools` prints the table:

| Tool | Runs as | Goes on with | Tried on |
| --- | --- | --- | --- |
| Claude Code | claude -p | --resume SESSION | not tried |
| Codex | codex exec | resume SESSION | not tried |

"Not tried" means that the row was written from the tool's documented
options, and that no sleep and wake was carried out with the program yet.
A command line is only understood when Aeon knows every option in it.

**What is not stopped.** A task whose tool is not in the table, whose command
has an option Aeon does not know, that keeps no session, that has not named
its session, whose session the tool has not kept on this computer, or that
has a secret on its command line or in the check of its task (Aeon keeps none
in a file) is not hibernated, and nothing of it is stopped. Aeon says why and
offers Freeze. A task that Aeon did not start cannot sleep either: nothing
would wake it. A task that is being stopped is stopped, not put to sleep.

**What happens.** Before anything stops, Aeon prints what the task holds, as
the system measures it: the agent, its builds (build tools and compilers with
all they started), and its `aeon run`. `--dry-run` ends there. Then the `aeon
run` of the task ends the whole tree as `aeon stop` does, keeps the session,
the folder, the command, the limits and the time already used in
`hibernate.json` of the state dir, and ends with exit code 75. Aeon then
prints what did come free:

    T12 by Claude: holds 1.2 GB: the agent 800 MB, its builds 400 MB, its aeon run 6.0 MB in 4 processes. It can go on later with Claude Code session 0f3a...
    T12 by Claude: asleep. 1.2 GB came free: no process of it is left. `aeon wake r12` lets it go on

With a DURATION (`2h`, `45m`) one small Aeon waits and wakes the task then.
If what the task goes on from cannot be written once its processes have ended
(a full disk), the task cannot sleep: its run ends as stopped, not as failed,
and says that the task needs a new start.

**Wake** starts the same command again on that session, in the same folder,
with a short word to go on. The files in the folder are as they were. A build
that was stopped half-way is named in that word, so that the agent starts it
again by itself; Aeon starts none. A wake that does not come about leaves the
task asleep and says why.

**The record.** A run that slept is one run: one log, one start, one end.
`actions.jsonl` has a row `hibernated` where the processes ended and `woken`
where they go on, and the same `stdout.log` and `stderr.log` go on. `aeon
runs` shows the state `hibernated`. It is no failure and no loss, and counts
by run do not change. The clocks stand still while it sleeps: the time used,
the timeout and the watchdog count only the time awake. The files it changed
are counted from before its first start. The model calls in the log, and
their tokens, are counted over both parts; the figures that the tool reports
by itself at its end are those of its last part, as far as the tool counts
only from where it went on. `aeon stop RUN-ID` closes a sleeping run as
stopped; other signals to it are refused. A run whose log got its end while it
slept, as one given up for lost, is not woken and is listed no more.

**After a restart of the computer** the sleeping tasks are still listed by
`aeon hibernate --list` and woken by `aeon wake`. Only a sleep with a
DURATION loses its waiting Aeon: the list then says that the task is due.

**A session that is gone.** If the tool no longer has the session, or says so
when it is started again, Aeon says so, closes the run as stopped (not as
failed), and the task needs a new start.

**`--trim`** is for a task that is frozen or paused, and stays so. It asks
the system to move the task's memory out of RAM: Windows empties the working
sets of its processes, Linux reclaims the memory of the group Aeon made for
the run (`memory.reclaim`; without such a group it is refused). A task that
runs is refused, as it would take its memory back at once. This only
moves the memory to disk, to the page file or swap. Nothing is given back for
good, and it comes back into RAM when the task goes on. Aeon prints the
figures before and after.

## Runs without an owner

Each condition is told from the run's log and the OS, never guessed. A
process is the one a log names only when its number and its start agree, so a
reused number is not mistaken for it.

| Condition | When |
| --- | --- |
| lost | the run started and has no end, and no process carries it |
| orphan | a process of the run lives, but its `aeon run` is gone; also a headless agent whose session, seen above it by this view, is gone. A dispatcher that ends while its `aeon run` lives on leaves no orphan |
| leftover | the run ended, and processes it started still live |
| stalled | it lives, but for 30 minutes in which the machine was awake there was no output, no processor use and no file change. A run that waits for an answer or is paused is not stalled |

A view that sees a run lost in two scans at least a minute apart closes it in
the event log, once, however many views are open. A closed run is neither
landed nor failed; the header counts the day's as `lost 1`, only when there
are any. Nothing here ends a process by itself.

`aeon stop RUN-ID` ends an orphan or what is left over: the processes the
run's log names and their children, no others. It compares the number and the
start of each before it ends it, and refuses when the log does not say when
its processes started, as those of older Aeons do not. What another
`aeon run` below it carries is left alone. Of a lost run it says that nothing
is running any more. `aeon runs --json` and the MCP tool
`runs` give the same per run as `zombie`; only the orphans whose session left
show in the view alone, since no log tells of them.
