# Changelog

Task numbers name the landings on main. The evidence per component (commit and
test) is in [docs/1.0-RELEASE-REVIEW.md](docs/1.0-RELEASE-REVIEW.md).

## 1.0.0a (2026-12-22, alpha)

The first release, an alpha. The command set is frozen: `aeon --help`, README.md and
skill/references/commands.md list the same commands. The licence is
BSD-3-Clause (LICENSE); before this release it was 0BSD.

### Components

- A1-CORE: agent recognition and the Linux and Windows baselines (T209, T210, T211).
- A1-VIEW: the live view, `aeon top`: panes per agent, keyboard navigation, layouts for narrow and short terminals, the terminal put back on signals (T689, T690, T724, T1378).
- A1-VALUE: lines live, on branches and landed, and the cost per accepted task (T616, T618).
- A1-BRIEF: superseded by the hourly report and the MCP server (T594, T596); `aeon export --brief` still writes the efficiency snapshot.
- A1-REPORTS: built-in reports, `aeon report`: hourly, weekly, ledger and agent (T596, T597, T607).
- A1-MCP: `aeon mcp`, an MCP server over standard input and output (T594, T595, T747).
- A1-DEEP: opt-in deep collectors, eBPF on Linux and ETW on Windows, off by default; transfers are counted per run (T691, T692, T693, T1278).
- A1-WRAP: `aeon run` keeps a worker's process tree together and logs its actions (T259, T260).
- A1-SUPERVISE: `aeon runs`, `aeon watch` and `aeon stop` for orchestrators, with policy flags (T734).
- A1-WATCHDOG: quiet, stall and cap limits per run, and finished but unreviewed runs on the hourly cover (T308, T511, T970, T1570).
- A1-SKILL: the skill for AI agents and its references, checked against the code (T423, T596, T807).
- A1-BENCH: `aeon bench`, a pinned local suite; trials run only with `--mode benchmark` (T421, T1437).
- A1-PROFILE: `aeon profile`, measured strengths and weaknesses per agent and model, without a ranking (T492, T1437).
- A1-LEDGER: `aeon ledger`, one database of all agent work with true cost, survival and audit (T571, T576, T577).
- A1-ARCHIVE: closed ledger files and old logs archived, verified and then removed (T576, T1325).
- A1-MARKET: market rates with dated prices and manual sources (T299, T618, T806).
- A1-MARKET-BASKET: the basket price of one solved task (T411).
- A1-PROMPT: model tiers, the prompt compiler and the scaffolding controller, `aeon prompt` and `aeon tune` (T660, T716).

### Landed beside the components

- `aeon scan` finds the installed agent CLIs and turns read-only usage probes into readings; a refused probe is recorded as failed, never as a figure (T1442, T1442b, T1521, T1521b).
- `aeon dispatch` sends a dispatch request to the `aeon-dispatch` node, which admits or refuses it and audits the decision; it does not schedule (T1521, T1521b, T1588, T1593).
- `aeon signal` sends a run a control signal through liminal-net (T1455, T1483, T1502).
- `aeon run --a2a`, `aeon event`, `aeon card` and `aeon protocols`: A2A tasks and CDEvents (T1464).
- `aeon agents`: Aeon's own agent registry, instance store and system event collector, with every agent process in the live view (T1449, T1450, T1451, T1452, T1454, T1505).
- `aeon record` and the state dir: Aeon keeps its own data and no longer reads the planning tree (T1453). `aeon record instance` adds an agent known from recorded history (T1480, T1605).
- The live view's providers fold with Left, Right and Space, or all at once with F5, and a key bar on the last row shows what each key does now; F1 lists every key. Left and Right no longer move the selection, Esc no longer quits, and `m` is gone (T1606).
- `--log LEVEL` of `aeon bench run` and `aeon tune`, or `AEON_LOG`: what a pass does while it runs, on stderr, at the levels off, error, warn, info, debug and trace; stdout stays the result alone (T1606).
- Every command that reads recorded data reads the state dir: `aeon quota`, `aeon history`, `aeon export` and the `aeon bench` commands read the current directory until T1606. Results of an earlier `aeon bench run` stay in the folder it was started in; name that folder with `--root`.
- Errors about a missing or damaged state file name the file, and one broken task file no longer hides the other queues from MCP clients (T1606).

- The live view is one table (T1606): the known providers always, a model only while it runs, and every running job once under its model, with its background agents under it. A job says its task ID, `TASK` or `CHAT`, its name, and whether it runs in an app or a terminal; process IDs and per-process figures moved to the details. The separate RUNS and process rows are gone, with the `r` and `i` keys.
- A run started with `aeon run --task ID::PROJECT` shows its task, state, tokens and cost in the live view again, and is no longer taken for another agent when its process ID is lower than its parent's (T1606).
- The Codex desktop app is counted with all its processes, and a recorded OpenRouter balance shows (T1606).

- BALANCE and PACE use the newest plan reading of either store, the event files or records.db. The live view read only the event files, so it showed an old Codex reading while `aeon run` stored newer ones in records.db. `aeon quota`, `history`, `export`, the reports, the policy caps and MCP `quota` take their readings from the same place, and Codex's `primary` limit is called `weekly` where it is one (T1606r).
- A reading whose window has reset is `unknown` everywhere, with the last good figure; a reading older than an hour says so on the provider's second line, as in `read 3h ago` (T1606r).
- A failed probe no longer hides a good reading whose window has not reset: balance and pace stay, and the second line says how old the reading is and that the probe failed, as in `read 2h ago, probe failed`. The same holds for dollars, which have no reset. `aeon quota --json`, MCP `quota` and the hourly report carry the failure as `probe_failed_at`; `unavailable_since` now means only that nothing current is known, because the window ended or there never was a good reading. `aeon tune` starts no paid pass on such a reading (T1742).
- A pay-as-you-go account (OpenRouter) shows a dash for PACE, in the live view and, for its clients, in the hourly report's table, instead of a run-out date or a rating. The hourly report keeps its ETA column, and its JSON fields are unchanged (T1742).
- A usage probe may take 20 s, in `aeon scan`, the live view and `aeon run` (5 s and 15 s before); a version call still 5 s. `grok usage --json` of Grok 2.0.25 starts a background service first and was recorded as "no answer". The live view scans on a thread of its own, so a slow probe delays neither the screen nor a key (T1742).
- `grok usage --json` of 2.0.25 with its fractional percentage is read whole and shown rounded, as in `96.6%`, in the live view and `aeon quota` (T1742).
- A job's name stands in double quotes in the live view (T1747).
- The Grok Bot desktop app is recognised: one line under Grok with its load, and a row for each open conversation (T1747).
- The live view reads Codex's and Grok's newest plan readings from their own files once a minute, as `aeon quota` does. On Windows an Aeon started by a packaged app has a private `records.db`, so the view in a terminal could show an 18 hour old balance (T1747).

- Aeon's own runs reach its database (T1745): the live view, `aeon run` and `aeon event` add the runs and outcomes of `events.jsonl` to the tables of `records.db` from where the last pass stopped, and the first pass adds the earlier ones. `aeon history`, `aeon report` and the live view's landed and failed counts use the same runs. The counts are now runs, not tasks, and history counts a landing on the day it landed. `records.db` has a version (`PRAGMA user_version` 1) and the new columns `dispatch.project` and `output.decided`; its rows stay.
- `aeon event` takes `--commit`, `--added`, `--removed`, `--test-lines`, `--code-lines` and `--cost`, and MCP `event` the same; a failed run's last event carries its exit code as `liminal.exit` (T1745).

- `aeon --installed` prints the agent CLIs the last `aeon scan` found, `--json` included; they are no longer part of the live view (T1606).

### Renamed

- Before 1.0 the program had another name; it is now Aeon and its binary is `aeon` (T1463). The former name is gone (T1761): no second binary, only `AEON_*` variables, no copy of a former state or config folder, and no reading of files written under that name. In a benchmark result the build stands in `harness.aeon`.
