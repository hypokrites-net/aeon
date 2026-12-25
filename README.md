# Aeon

Aeon monitors and controls AI coding agents (Claude, Codex, Grok, Gemini and
OpenRouter models) from the terminal: which agents are running, what each task
costs, and how much of each plan is left. It runs on Windows and Linux.

## The screen

```
Aeon  24 DEC 26  07:50:12 UTC  CPU 82%  MEM 57%  - 2000ms +  landed 129  failed 3

AGENT PROVIDER              BALANCE     PACE       REFRESH     CPU       RSS  FILES   LOAD  PROCS
Claude (Anthropic)              60%   behind   by hand 12m    3.1%    812MiB   2210   0.42     14
  Claude app  9 processes  cpu 1.2%  rss 410MiB
  Claude·claude-opus-5-6·medium                               1.9%    402MiB   1100   0.40      5
    TASK  "Example planning"  app  busy  1h12m
      tokens 90210:8120  lines +34/-2  my-repo
      T1234  "Coder: parser"  opus-5-6·high  agent  running  12m04s
    CHAT  "Ideas for a name"  app  idle  3h01m
Codex (OpenAI)                  76%  on time         27:42    0.4%    180MiB    310   0.05      2
  Codex·gpt-6.3-astra·low                                     0.4%    180MiB    310   0.05      2
    T1235  running  5m10s
Gemini-AG (Google)          unknown  unknown  failed 12:05
  last seen 7h20m ago
```

## Install

On Windows, download the program from the
[releases](https://github.com/hypokrites-net/aeon/releases) and run it in a
terminal. Elsewhere, build it with a current stable Rust and a C compiler:

    git clone https://github.com/hypokrites-net/aeon
    cd aeon
    cargo build --release

The program is then `target/release/aeon`. `target/release/aeon install` copies
it into your own folder of programs, so that you can call it as `aeon`; every
example here does. It says what to do when that folder is not on your `PATH`.

`aeon run` dispatches and controls one worker, `aeon top` only monitors, and
`aeon pause 50m` [pauses all local runs for 50 minutes](docs/manual/runs.md#pause-and-resume).
`aeon stop` / `aeon signal` control a run. A person can also freeze, halt and
prioritise what runs, [in the view or by command](docs/manual/runs.md#freeze-halt-and-priority).

Aeon stands alone. It keeps what it records in its own
[state dir](docs/manual/settings.md#state-dir-and-aeon-record) and reads no other tool's files
apart from the agents' own session logs. [DESIGN.md](DESIGN.md) says how
it is built.

## First steps

Nothing has to be set up. `aeon setup` looks at what is there, changes nothing
by itself, and asks for the rest in plain words, one question at a time: where
Aeon records, your key, what the screen opens with. Enter takes what it
recommends. In its windows Tab skips a step and F10 stops; on a small terminal,
where the questions are plain lines, `s` and `q` do that. You can do it [any
time](docs/manual/settings.md#aeon-setup). Then try these in the folder of a
project of yours; the state dir is made when something is first recorded.

1. `aeon` opens the live view: the agents that run now, whoever started them.
   F1 lists the keys, `q` quits.
2. `aeon scan` finds the agent CLIs you have installed and reads the plan
   usage of those that tell it; `aeon --installed` shows the list again.
3. Start an agent on a task through Aeon, so that it is recorded and can be
   stopped as a whole. Everything after `--` is your own command:

   ```sh
   aeon run --agent Claude --task T1::Website --run-id t1-a --log logs/t1-a -- claude -p "Which pages have no title?"
   ```

   `--task` is an ID you choose and the [project](docs/manual/settings.md#projects) it belongs to.
   `--run-id` names this attempt; take a new one, and a new log folder, for
   the next, and keep `logs` out of version control. `aeon run` stays until the command ends, shows its output and
   ends with its exit code.
4. In another terminal, in the same folder, `aeon runs --json` lists the runs
   logged under `logs`, and `aeon stop t1-a` stops this one with everything it
   started. An agent that does not end when asked, as most on Windows, is
   ended by force after 30 seconds. Of a run that ended already, or was cut
   off, the command says that there is nothing to stop.
5. `aeon event change.merged --task T1::Website --run-id t1-a` says that you
   took the work over. Only you know that, so nothing counts as landed before.
6. `aeon quota` shows how much of each plan is used. It prints nothing until
   there is a reading: Codex and Grok write theirs on this machine, Claude's
   comes from a run, and any other can be entered with
   [`aeon record probe`](docs/manual/settings.md#state-dir-and-aeon-record).
7. `aeon report hourly` prints the last 24 hours and 7 days as JSON. Figures
   nothing was recorded for are null or empty, and `stale_since` names what is
   missing.

To try all this apart from your own records, set `AEON_HISTORY_DIR` and
`AEON_HOME` to an empty folder first.

## 12 everyday commands

- `aeon top` opens the live monitor, also the default when you run `aeon`; it only monitors. `aeon top --look` shows the same in [panels](docs/manual/screen.md#panels). F12 turns on [admin mode](docs/manual/screen.md#admin-mode): the system asks you (the Windows prompt, or sudo) for the rights of a small helper that only reads, and Aeon then shows events at once and, on Windows, the bytes each agent and task sends, receives and writes to a disk; F12 again ends the helper. It asks only where Aeon is installed so that administrators alone can change it.
- `aeon scan` finds the installed agent CLIs (PATH and known install places), records each one's version and first/last seen in installed.json, turns read-only provider probes into readings, and writes into the ledger what is new about a tool.
- `aeon --installed` lists the agent CLIs the last `aeon scan` found, with version, provider, probe state and path; `--json` prints them as JSON. It starts nothing.
- `aeon run --agent NAME --task ID::Website --run-id RUN-ID --log DIR -- COMMAND` runs a command and records its output; `--a2a FILE` takes the task as an A2A message instead.
- `aeon runs --json` lists supervised runs.
- `aeon stop RUN-ID` stops a run with everything it started and waits until it ended.
- `aeon pause 50m` [pauses Aeon runs](docs/manual/runs.md#pause-and-resume).
- `aeon resume` resumes them early.
- `aeon sessions --agent codex --json` lists local sessions for an agent.
- `aeon quota --json` prints the newest plan usage reading per agent and window.
- `aeon report hourly json` prints the hourly report.
- `aeon --help` lists commands and options.

## Read on

- [Manual](docs/manual/README.md)
- [Full command reference](docs/manual/commands.md)
- [Aeon skill](skill/SKILL.md)
- [Changelog](CHANGELOG.md)

## Licence

Aeon is [BSD-3-Clause](LICENSE). The benchmark tasks under `bench/` keep the
licences [the benchmark guide](bench/README.md) names (0BSD and [MIT](bench/LICENSE)). The eBPF
program `linux-deep/deep.bpf.c` is BSD-3-Clause or GPL-2.0, at your choice.
The library in `vendor/liminal-net/` is [0BSD](vendor/liminal-net/LICENSE).
The crates it is built with are listed in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
