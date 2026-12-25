<!-- SPDX-License-Identifier: BSD-3-Clause -->

# JSON contracts

Each heading identifies one example. Schema is the format version where
present. Treat null and `"unsupported"` as unavailable. Never turn missing
usage into zero. Examples are independent fixtures.

## runs

```json
[{"schema":1,"agent":"Codex","task":"T1","run_id":"r1","state":"running","elapsed_ms":1200,"paused_ms":0,"running_ms":1200,"process_count":1,"cpu_ms":45,"peak_memory":4096,"exit_code":null,"flags":[],"flag_details":[],"last_progress":"2026-01-01T00:00:01.000Z"}]
```

Array of retained runs. Join by unique `run_id` across attempts at a `task`
by an `agent`. `state` is running, quiet, paused, stalled, stopped,
finished-unreviewed, closed or lost (no process carries it and nobody saw its end: neither landed
nor failed). A run that needs a look also has `zombie`: `condition` (lost,
orphan, leftover or stalled), `why`, `age_ms`, `resident_bytes` and
`processes`; runs the event log knows outside the root are added when they
have one. `last_progress` is UTC. `elapsed_ms` measures wall time, `paused_ms` the
part of it in which the run was paused or frozen and `running_ms` the rest,
`process_count` counts distinct observed start PIDs, `cpu_ms` measures
tree CPU time and `peak_memory` is bytes. `exit_code` can be null while
active or on spawn failure. `flags` lists detected problems, `flag_details`
what shows each.

## watch

```json
{"schema":1,"agent":"Codex","task":"T1","run_id":"r1","state":"quiet","elapsed_ms":601000,"paused_ms":0,"running_ms":601000,"process_count":1,"cpu_ms":45,"peak_memory":4096,"exit_code":null,"flags":["no_output"],"last_progress":"2026-01-01T00:00:01.000Z"}
```

One runs row per line, without `flag_details`. Update the matching attempt on each transition.

## live

The live agent pane shows process-tree totals as text. For example, a
tree with one listener and one socket with a remote endpoint can show

```text
FDs 12  Net 2 sockets
Conn 1  In - B/s  Out - B/s
```

**FDs** counts open file descriptors (**Handles** on Windows). **Net**
counts sockets including listeners. When sockets are visible in the frame,
**Conn** counts only sockets with a remote endpoint. A trailing star
marks a partial count. A dash means unavailable, including a partial
reading with no observed resources. Only complete counts can show zero.
**In** and **Out** are bytes per second. Both show a dash because the
socket tables lack per-socket transfer counters.

## policy

```json
{"forbidden_commands":["git push"],"no_network_agents":["Codex"],"idle_minutes":5,"max_duration_minutes":60}
```

Input for runs/watch. Executable or command prefixes flag `forbidden_command`.
Exact agent names flag `network` on recorded connections. Silence at the
idle threshold flags `no_output`, exceeding duration flags `duration_cap`.
Recorded writes beyond the launch directory can flag `outside_worktree`.

## action

```json
{"schema":1,"ts":"2026-01-01T00:00:02.000Z","type":"end","run_id":"r1","exit_code":0,"duration_ms":2000,"timed_out":false,"stopped":false}
```

In `actions.jsonl`, `ts` is UTC and `type` selects the payload. Start
identifies the command and containment. Process starts and exits track
PIDs with their `started`, samples track progress and resources records totals. The end records
status, actual runtime, timeout and stop indicators, plus `spawn_error`
on launch failure. Collector extensions can add file, net and model events.

## summary

```json
{"schema":1,"run_id":"r1","agent":"Codex","task":"T1","exit_code":0,"duration_ms":2000,"process_count":1,"totals":{"cpu_ms":45,"peak_memory":4096,"io_bytes":512,"model_calls":0,"failed_model_calls":0,"tokens_in":null,"tokens_out":null},"flags":[]}
```

`run --summary` nests final counters under `totals`, including transferred
`io_bytes` and the `model_call` counts (`model_calls`, `failed_model_calls`, and `tokens_in`/`tokens_out`, null when no call reported tokens). Missing resources give zero counters. Missing end leaves
`duration_ms` null. Check `timed_out`, `stopped` and
`all_model_calls_failed` flags even on apparent success.

## sessions

```json
{"sessions":[{"session_id":"s1","run_id":"unsupported","model":"m","usage":{"input_tokens":12,"cached_input_tokens":4,"output_tokens":6,"reasoning_output_tokens":"unsupported"},"turns":[{"turn_id":"t1","model":"m","effort":null,"usage":{"input_tokens":12,"cached_input_tokens":4,"output_tokens":6,"reasoning_output_tokens":"unsupported"}}]}],"malformed":0,"unknown":0}
```

`session_id` identifies a conversation. Match dispatch by `run_id` when
available. Session `usage` aggregates `turns` identified by `turn_id` and
`model`; `effort` is the turn's reasoning effort when the session records
it, else null. Counters separate fresh input, cached input, output and reported
reasoning. Avoid adding reasoning again to output. Adapters may supply
unsplit `prompt_tokens`, `rounded` estimates, `cost_usd`, `start`/`end`
times or `probes`. Summary-only sessions lack a turn breakdown.
`malformed` counts bad records and `unknown` unrecognized records.

## records.db

`aeon ledger build` writes no JSON. Its SQLite tables: dispatch, run,
output, review, flag, orchestration, landing, survival, price,
task_cost, quota, quota_dispatch, quota_error, own_run (the runs of
events.jsonl), skip (file, line, reason for every record not imported) and src
(file, line of every record that became a row; `ledger archive` checks a
file against src + skip before archiving it). Build reads
records/archive/*.jsonl.gz members as well as live records/*.jsonl.
`records/archive/MANIFEST.json`: `{"files": [{file, archive, records, bytes,
sha256, archived_at, db_rows}]}`; `logs/archive/<day>.index.json`: `{day,
archive, archived_at, files: [{path, size, sha256}]}`.
`run.usd_source` is `exact` (the end record's `usd` or `cost_usd`; the record's own
`usd_source` when it names one, e.g. `openrouter:generation`; a record with
`usd_source` `unknown` carries no exact cost whatever its `usd`),
`estimated:plan` (tokens × the agent's per-token price in
config/plans.md), `estimated:market` (tokens × the daily market average in
market/prices.json) or `unknown` (usd NULL). Input is priced in two parts: fresh input (`tokens.fresh_in`) at the full input rate and cached reads (`tokens.in` - `fresh_in`) at the cache-read rate, which is the `cache_read` $ per token in market/prices.json when given, else 0.1 × the input rate (`cost::CACHE_READ_FRACTION`); a run with no `fresh_in` counts all input as fresh. The ledger report and the hourly value price market $ per line the same way, so both sides of value are counted alike. Agent names go through one alias table (`names::agent_name`: case ignored, `Grok CLI` = `Grok`, `DeepSeek` = `DeepSeek-OR`) in ledger cost (plan lookup), the ledger report, profile and the reports. `price` holds each plan
(agent, date, monthly `plan_usd`) and rows with agent `market`
(`market_avg` = $ per 1M in + 1M out, by date).

## ledger verify

`{state, records, head, method, chain, since, sealed: {files, bytes}, first,
faults, more_faults, breaks, forks, outside: {lines, unsealed, file, line, why, sealed, sealed_files, sealed_since, sealed_last, waiting, doubtful, unsealed_file, unsealed_line, unsealed_why},
halves, unknown_method, unread, index, no_agent, no_host, signatures, anchors}`. `signatures` is null until somebody signs, else
`{identities, signed, unsigned, keys: [{fingerprint, name, kind, host, keyring, records, first, last}], recovered, refused}`; `name` is null for a key that no identity here has, or the one of an attached file, which `keyring` names then. `state` is `whole`, `none` (nothing
recorded yet), `forked` (until the next record), `outside`, `unchecked` or `broken`; each of `forks`
names the second record with a number, and the record that joined the two;
`first` is the first fault
(its kind, number, file, line and text) or null; `index` says how records.db
differs, else null; `outside` counts the `lines` that were not written through the chain: `sealed` by a record since (in `sealed_files` files, from `sealed_since` to `sealed_last`; no fault), `unsealed`, and `waiting`, those of the unsealed that nothing shows to be older than a minute, and `doubtful`, those of a seal that does not fit or cannot be checked, as many as it names (`state` is `broken` or `unchecked` then). `state` is `outside` only when some are unsealed and not waiting; `file`, `line` and `why` are of the first of all, `unsealed_file`, `unsealed_line` and `unsealed_why` of the first to look at; `no_agent` counts the runs whose records name no agent,
`no_host` the records that do not name their computer; neither is a fault. `anchors` is `{text, newest: {name, number, hash, time,
age_s}, places: [{name, given, notes, others, newer_form, no_note, newest,
wrong, error, failed}], error}`: the outside notes, how old the newest one is
that fits, and what is wrong with a place. A note that does not fit is a fault
(`cut off`, `rewritten` or `replaced`). With `aeon ledger head --json`: `{number, hash, method,
chain, state}`.

A report, rating, profile, history or cost document whose records are not a
whole chain has `chain: {state, text}` beside its figures; say so when you
quote them.

## ledger cost

```json
{"orchestration_usd":2.0,"runs_usd":7.15,"tasks":[{"failed":1,"failed_unknown":0,"failed_usd":2.0,"fix_rounds":2,"orchestration_usd":0.5,"run_usd":1.4,"runs":2,"task":"T1","true_usd":3.9,"unknown_runs":0},{"failed":1,"failed_unknown":0,"failed_usd":0.25,"fix_rounds":1,"orchestration_usd":0.5,"run_usd":3.0,"runs":3,"task":"T2","true_usd":3.75,"unknown_runs":0},{"failed":1,"failed_unknown":0,"failed_usd":0.5,"fix_rounds":0,"orchestration_usd":0.0,"run_usd":0.0,"runs":2,"task":"T3","true_usd":0.5,"unknown_runs":1},{"failed":0,"failed_unknown":0,"failed_usd":0.0,"fix_rounds":0,"orchestration_usd":1.0,"run_usd":0.0,"runs":0,"task":"T9","true_usd":1.0,"unknown_runs":0}],"total_usd":9.15}
```

One row per task, sorted. `run_usd` covers landed and open runs,
`failed_usd` runs whose outcome is not `landed` (or, with no outcome, a
non-zero exit); `fix_rounds` sums `rework_rounds`. `orchestration_usd` is
the task's equal share of each Claude row that `serves` it (a row serving
nothing is charged to its own task). `true_usd` = run_usd + failed_usd +
orchestration_usd, and the tasks' `true_usd` sum to `total_usd` = `runs_usd`
+ `orchestration_usd`. `unknown_runs` counts runs priced at $0 because
neither usd nor tokens were recorded; figures are rounded to 6 decimals.

## report hourly

```json
{"schema_version":1,"report":"hourly","generated_for":"2026-12-17T18:00:00Z",
 "cover":{"flags":[],"unreviewed":[],"date":"2026-12-17","hour":"2026-12-17T18:00:00Z","headline":"Ledger landed.","since":"2026-12-16T18:00:00Z","until":"2026-12-17T18:00:00Z","tasks_landed":2,"tasks_failed":4,"rating":5.0,"rating_scale":"0-10","rating_count":2,"usd":4.0,"agent_s":4620.5,"balance_usd":38.25,"commits":null,"lines_added":null,"lines_removed":null,"stale_since":null},
 "weekly":{"since":"2026-12-10T18:00:00Z","until":"2026-12-17T18:00:00Z","tasks_landed":3,"tasks_failed":4,"rating":6.67,"rating_scale":"0-10","rating_count":3,"usd":4.25,"agent_s":7020.5,"balance_usd":38.25,"commits":null,"lines_added":null,"lines_removed":null,"stale_since":null},
 "by_agent":{"window":"24h","since":"2026-12-16T18:00:00Z","until":"2026-12-17T18:00:00Z","unattributed":{"runs":0,"landed":0,"failed":1,"blocked":0,"usd":2.0,"agent_s":0.0,"landings":0},"rows":[{"agent":"Codex","runs":1,"landed":1,"failed":1,"blocked":0,"rating":5.0,"usd":null,"agent_s":0.0,"commits":1,"lines_added":11,"lines_removed":10,"coded_lines":21,"lines":300,"ledger_usd":1.5,"usd_per_line":0.005,"l_per_10c":20,"value":2.46}],"stale_since":null},
 "by_agent_7d":{"window":"7d","since":"2026-12-10T18:00:00Z","until":"2026-12-17T18:00:00Z","unattributed":{},"rows":[],"stale_since":null},
 "value":{"market_l_per_10c":null,"market_per_line":null,"tokens_per_line":null,
   "committed":{"used":15.4,"partial":false,"budget":13.55,"per_task":7.7,
     "agents":{"Codex":{"usd":6.67,"exact":false,"lines":21}},"market_per_line":0.0123,"tokens_per_line":{"in":40.0,"cached":0.0,"out":10.0,"runs":1},"ledger_tokens_per_line":{"in":1200.5,"out":80.25,"runs":7},"ledger_market_per_line":0.0123,
     "market":{"in":3e-06,"out":2e-05,"date":"2026-12-17","models":["openai/gpt-6"]}},
   "stale_since":"2026-12-17T18:00:00Z","missing":"records.db, git repos"},
 "pacing":{"since":"2026-12-10T18:00:00Z","until":"2026-12-17T18:00:00Z","agents":{"Claude":{"agent":"Claude","ts":"2026-12-17T07:00:00Z","pct":43,"t":2.6,"target":37.1,"gap":5.9}},
   "chart":{"lines":["Codex 38.5% used · target 71.4 (t=5.0) · -32.9 behind · next: behind: pull briefs forward"],"resets":"Resets (UTC): Codex 12-19 16:00.",
     "series":{"Codex":[[5.0,38.5,"2026-12-17T16:00:00+00:00"]]},"starts":{"Codex":"2026-12-12T16:00:00+00:00"},"models":{"Codex":"gpt-6.3-astra"}},"stale_since":null},
 "git":{"source_paths_only":true,"last_24h":{"commits":4,"by_repo":{"repo":4},"added":47,"removed":10,"untagged":[3,36,0],"git_agents":{"Codex":[1,11,10]},"coded_lines":{"Codex":21}},"last_7d":{},"day_coded":[["2026-12-17","Codex",24]],"repos":["example/repo"],"stale_since":null},
 "ledger":{"figures":null,"report":null,"stale_since":"2026-12-17T18:00:00Z","missing":"records.db"},
 "needs_you":{"items":[{"code":"A1","repo":"website","item":"decide the cadence"}],"stale_since":null},
 "prompt_levels":{"rows":[{"agent":"Codex","model":"gpt-6.3-astra","level":6,"tier":"T2","level_tier":"T2","frozen":false,"last_change":null}]},
 "not_ported":[]}
```

`stale_since` is null when the section's source was read; otherwise the
report time, with `missing` naming the sources (records/*.jsonl, records.db,
reports/notes.md, git repos, config/plans.md, market/prices.json; comma
separated). Git figures (cover/weekly `commits`, `lines_added`,
`lines_removed`; by_agent `commits`, `lines_added`, `lines_removed`,
`coded_lines`; section `git`) are null, never 0, when no repo was read: repos
are the `git.trees` of ROOT/history.json. Commits and
lines count every ref, no merges, each sha once, by the last `Coded-By:`
trailer, else by the agent that `git.authors` in history.json gives for the
author's address. A commit of nobody counts in `commits` and `by_repo`, never
for an agent; `untagged` has them as [commits, added, removed]. Only
source paths (`git.source_paths_only`: no logs/, brief/, ledger/, target/,
vendored trees, lock files, *.log, *.jsonl, *.db, or files over 1 MB at the
commit) count;
`coded_lines` = Coded-By-tagged lines only. `value.committed` is the
committed $ per plan agent (config/plans.md: subscriptions price/30 a day,
deposits metered + expiring, free 0, dropped rows left out) and its coded
`lines`. Aeon ranks no agent (no σ, z, value %, bar or podium).
Its tokens and market $ per line are the log's (fresh input);
the ledger's are shown beside as
`ledger_tokens_per_line` and `ledger_market_per_line`. `by_agent` (24 h) and
`by_agent_7d` have the same rows; a record without an agent takes its run's
(start or dispatch, by run_id); records of runs with no agent anywhere are
never a row, only summed in `unattributed`. Market prices are read from market/prices.json only.
`pacing.chart` is the week: per pool (Claude, Codex, Grok,
Gemini-AG, Gemini-GPT, OpenRouter) [day since reset, % used, time] points,
reset `starts`, `resets` text, `models` and one status `lines` row per
agent. Landed counts outcome `landed` and task-end `done`/`landed`;
failed counts outcome `failed`/`dropped`, task-end `failed` and verdict
outcome `failed`; rating = mean verdict score (done 10, partial 5,
not_done 0) excluding provider-blocked runs (counted in `blocked`);
`agent_s` = wall_s (else duration_s) of ended runs, not exit -1;
`usd` = Σ cost of the runs that ended, each once: a correction, else the end's cost, else the balance's; `balance_usd` = the latest balance before the hour.
`cover.flags` lists supervision flags first detected in the 24-hour window, ordered by time. Each run records each flag once in `logs/.../flags.jsonl` with its timestamp, run ID, task and agent.
`cover.unreviewed` lists runs that ended with exit 0 in the last week and have no verdict or outcome two hours after their end (the watchdog's finished-unreviewed state), oldest first: `ts`, `agent`, `task`, `run_id`, `hours` since the end.
`report ledger json` prints the `ledger report` document below.

## quota

```json
[{"agent":"Grok","window":"weekly","used_pct":3.4,"resets_at":"2026-12-28T18:04:11.000000000Z","observed_at":"2026-12-21T17:00:00.000000000Z","source":"scan","probe_failed_at":"2026-12-21T19:00:00.000000000Z","reading_id":"Grok:weekly:2026-12-21T17:00:00.000000000Z"},
 {"agent":"Codex","window":"weekly","used_pct":96,"resets_at":"2026-12-20T08:00:00.000000000Z","observed_at":"2026-12-19T17:00:00.000000000Z","source":"rollout","unavailable_since":"2026-12-20T08:00:00.000000000Z","reading_id":"Codex:weekly:2026-12-19T17:00:00.000000000Z"}]
```

`probe_failed_at`: a later probe failed, so the figure stands but is not a
fresh one. `unavailable_since`: the window ended, so the row is only the last
good reading. Both are absent for a current reading. A weekly row has `target`
while one holds (`aeon target`): `ends`, `use`, `by`, `why` and `ends_effective`,
the earlier of its end and the reset.

## report weekly

```json
{"schema_version":1,"report":"weekly","date":"2026-12-15",
 "week":{"iso_week":"2026-W51","since":"2026-12-14T00:00:00Z","until":"2026-12-16T00:00:00Z","landed":1,"failed":0,"lines":100.0,"usd":2.0,"usd_per_task":2.0,"usd_per_line":0.02,"stale_since":null},
 "by_agent":{"rows":[{"agent":"Codex","landed":1,"failed":0,"lines":100.0,"usd":2.0,"usd_per_task":2.0,"usd_per_line":0.02}],"stale_since":null},
 "value":{"market_per_line":null,"stale_since":"2026-12-16T00:00:00Z","missing":"records.db"},
 "pacing":{"rows":[{"agent":"Codex","ts":"2026-12-14T12:00:00Z","resets_at":"2026-12-18T00:00:00Z","pct":30.0,"t":3.5,"even":50.0,"gap":-20.0}],"stale_since":null}}
```

`report` names the document and `schema_version` versions its format.
`week` covers Monday through `date`, UTC days. The bounds include
`since` and exclude `until`. `iso_week` identifies the ISO year and week.
`week` and `by_agent.rows` give landed and failed counts, landed additions
plus removals (`lines`), spend (`usd`) and cost per landing and per line.
Each agent's `value` divides the market cost of those lines by spend,
using `value.market_per_line`. Missing inputs and zero divisors yield null.
`missing` and `stale_since` follow the hourly convention.

`pacing.rows` keeps the latest reading per agent and quota cycle.
`ts` is the observation time and `resets_at` the next reset if known.
After `t` days, `pct` is actual quota used, `even` is the percentage
expected at a steady seven-day pace and `gap` is actual minus expected
in percentage points.

## report agent

```json
{"schema_version":1,"report":"agent","agent":"Codex","date":"2026-12-15","week_start":"2026-12-14","until":"2026-12-16T00:00:00Z",
 "runs":[{"run_id":"r1","task":"T1","model":"m1","role":"coder","start":"2026-12-14T09:00:00Z","end":"2026-12-14T10:00:00Z","exit":0,"wall_s":3600,"active_s":null,"verdict":null,"outcome":"landed","rework_rounds":0,"stalled":false,"lines":100.0,"usd":2.0}],
 "totals":{"runs":1,"landed":1,"failed":0,"landed_rate":1.0,"rework_rounds":0,"stalls":0,"verdicts":{},"lines":100.0,"usd":2.0,"usd_per_task":2.0,"usd_per_line":0.02},
 "day":{"runs":[],"totals":{"runs":0,"landed":0,"failed":0,"landed_rate":null,"rework_rounds":0,"stalls":0,"verdicts":{},"lines":null,"usd":null,"usd_per_task":null,"usd_per_line":null}},
 "profile_scope":"all ledger records",
 "profile":[{"agent":"Codex","model":"m1","overall":{"n":1,"landed":1,"score":null,"note":"too few runs"},"roles":{"coder":{"n":1,"landed":1,"score":null,"note":"too few runs"}},"strongest":null,"weakest":null,"failure_modes":[]}]}
```

A run's `wall_s` is its real time; `active_s` is the part of it without
pause or freeze, null where the record of its end does not tell it.
For the selected `agent`, `runs` and `totals` span Monday (`week_start`)
through `date`. `day` repeats both for that date alone. Runs group by
the UTC date of their start (first observation if absent) and include
evidence before `until`, the midnight that ends `date`.

Each `run_id` links task, model and role to start and end times, exit
code, wall seconds, review `verdict` and recorded `outcome`. The row
tracks the highest rework round, stall evidence, landed additions plus
removals and dollar cost. Totals count runs, landings, failures (including
drops), rework rounds, stalled runs and each verdict. `landed_rate` is
landings divided by runs. Unit costs use landings and lines as above.

`profile_scope` applies to the per-model `profile` across the entire ledger.
`overall` and `roles` show sample size, landings and score or a note
explaining a missing score. `strongest` and `weakest` identify ranked
roles when available. `failure_modes` lists observed failure patterns.

## report usage

```json
{"schema_version":1,"report":"usage","generated_for":"2026-12-24T13:00:00Z",
 "accounts":[{"agent":"Codex","account":"plus-main","unit":"percent","since":"2026-12-21T00:00:00Z","until":"2026-12-28T00:00:00Z","read_at":"2026-12-24T13:00:00Z","used":25.0,"outside_aeon":13.0,"estimate":true,"newer":0,
  "people":[{"name":"Ana","used":12.0,"estimate":true,"runs":3,"minutes":150.0}],
  "orchestrators":[{"name":"sly","used":12.0,"estimate":true,"runs":3,"minutes":150.0}],
  "os_accounts":[{"name":"a-3fa9c1","used":12.0,"estimate":true,"runs":3,"minutes":150.0}]}]}
```

One row for each account at a provider. `unit` is `percent` of the week for a plan
and `usd` for the account that pays for agents on OpenRouter, whose `until` is null.
`people`, `orchestrators` and `os_accounts` each split the same use: their `used` and
`outside_aeon`, what was used while no run worked, add up to `used`. `estimate` is
true where a share is split by minutes. A null `name` is not said, a null
`account` has no nickname. `newer` counts the runs that worked after `read_at`: what they
used since is not in it.

## ledger report

```json
{"agents":[{"agent":"Codex","days":{"0":{"l_per_10c":4.5,"lines":90.0,"usd":2.0,"value":0.063},"30":null,"7":{"l_per_10c":3.75,"lines":75.0,"usd":2.0,"value":0.0525},"90":null},"cost_unknown":0,"landings":1,"usd":2.0}],"market":{"date":"2026-12-17","l_per_10c":71.428571,"market_per_line":0.0014,"tokens_per_line":{"cached":0.0,"in":1000.0,"out":100.0,"runs":1}},"models":[{"days":{"0":{"l_per_10c":4.5,"lines":90.0,"usd":2.0,"value":0.063},"30":null,"7":{"l_per_10c":3.75,"lines":75.0,"usd":2.0,"value":0.0525},"90":null},"cost_unknown":0,"landings":1,"model":"m1","usd":2.0}],"tasks":[{"days":{"0":{"l_per_10c":4.5,"lines":90.0,"usd":2.0,"value":0.063},"30":null,"7":{"l_per_10c":3.75,"lines":75.0,"usd":2.0,"value":0.0525},"90":null},"cost_unknown":0,"landings":1,"task":"T1","usd":2.0}],"unattributed":{"landings":0,"usd":0.0}}
```

One row per task, agent and model (sorted). `days` keys are 0, 7, 30, 90; a day is null until some landing of the
row has that survival check. `lines` = code alive + 0.5 × test alive; `usd`
= the row's share of task true cost (a task's cost split equally over its
landings) for the landings checked that day; `l_per_10c` = lines / (usd ×
10); `value` = l_per_10c / `market.l_per_10c`. `market`: `tokens_per_line`
= run fresh input tokens (`tokens.fresh_in`, cached reads excluded; else
`tokens.in`) and output tokens / landed lines added + removed over landed
runs with tokens,
`cached` = cached reads per line (`tokens.in` - `fresh_in`),
`market_per_line` = in × market $/input token + cached × cache-read rate
(market `cache_read`, else 0.1 × input) + out × market $/output token,
`l_per_10c` = 0.10 / market_per_line; null without market/prices.json
or tokens. Figures rounded to 6 decimals. A landing whose run has no start
record (no agent anywhere) is never an agent or model row: it stays in
`tasks` and is counted in `unattributed` (landings, usd).
A task with a failed run of unknown cost (`task_cost.failed_unknown`
> 0) has unknown cost, so its landings count in the row's `cost_unknown` and
the row's `usd`, its days' `usd` and `l_per_10c`/`value` are null (text:
`$unknown`), never the failed run counted as $0; `unattributed.usd` is null
likewise. Run rows also carry `finish_reason`, `request_id` (the provider's
request or generation id), `prompt_class`, `tier` and `template_version`
from the `end` record (NULL for older rows; records.db files built before
gain the columns).

`aeon ledger survival` (no JSON) updates `landing` (repo path, full
commit_id, lines_added, lines_removed, test_lines and code_lines = added test
and code lines by path rule, skipped = added + removed lines in logs/, brief/,
ledger/, target/, node_modules/, *.log, *.jsonl, *.db, binaries and files over
1 MB, never counted or blamed), keeps a commit index in `repo_index` (repo,
head) and `repo_commit` (commit_id, repo) and adds `survival` rows: commit_id, check_date
(YYYY-MM-DD), lines_alive (git blame -M -C -C at that date), days (0, 7, 30,
90), test_alive, code_alive.

## ledger

```json
{"runs":{"r1":{"end":{"event":"end","run_id":"r1","agent":"Codex","task":"T1","ts":"2026-01-01T00:00:02Z","exit":0},"verdict":{"event":"verdict","run_id":"r1","verdict":"done"},"outcome":{"event":"outcome","run_id":"r1","result":"landed"}}},"probes":{"Codex":[{"window":"weekly","resets_at":"2026-01-07T00:00:00Z","readings":[{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-01-07T00:00:00Z","used_pct":40}]}]},"balances":{"Meter":[{"event":"balance","agent":"Meter","usd_remaining":8}]},"malformed":0,"unknown":0}
```

`runs` maps IDs to latest stages after corrections. `event` names a stage.
Distinguish end status (`exit` at `ts`), reviewer `verdict` and actual
outcome `result`. Copy only the verdict object as one line when recording
that decision. `probes` groups ordered `readings` by agent, quota `window`
and reset instant `resets_at`. Compare `used_pct` within that pool.
`balances` holds deposit events including remaining dollars or run costs.
Check both error counters as for sessions.

## history

```json
{"schema":1,"torn_line_dropped":false,"corrupt_lines":0,"malformed":0,"git_configured":false,"days":[{"date":"2026-01-01","rows":[{"agent":"Codex","runs":1,"landed_tasks":1,"added":null,"removed":null,"quota_points":null,"cost_usd":null,"usd_per_landed_task":null,"usd_per_landed_line":null,"spend_cap_reached":null,"quota_cap_reached":null,"market_standard_usd":null,"usd_per_2m_tokens":null,"multiple_of_market":null}]}]}
```

Check incomplete tail, corrupt history count, malformed ledger count and Git
coverage first. Each UTC date in `days` has agent `rows` with ended runs,
distinct landed tasks, lines added/removed, weekly percentage points consumed
and total dollar cost. Unit costs divide by tasks or changed lines. Cap
booleans compare spend and quota with configured limits. Compare cost scaled
to two million tokens with the market standard via `multiple_of_market`
(above one costs more).

## queue list

`{"rows":[{"task","queue","tier":"T1|T2|T3","model","tags":{"kind","scope","context","checkable","inferred"?},"split_or_route_up":bool}]}`;
a row with invalid stored tags has `tags_error` instead. `aeon profile --json`
profiles carry `tier`, `landed_rate`, `empty_diff_rate` (null with no runs)
and `n` (newest 20 runs at most).

## left_out

The ratings, the profile and its `brief`, the reports, the costs, tuning and the benchmark reports carry `left_out` when runs were left out: `{runs, why, agents, reasons: [{reason, runs}]}`. `runs` is their number; `why` and `agents` map each reason and each agent to a number. The reasons array is most frequent first. `decided_by` maps who left them out to a number: a name with its role, or Aeon for what it read itself. Without left_out nothing was left out. The hourly report has it in `cover` and `weekly`, the weekly report in `week`, the agent report in each `totals`.

## strike

The preview has `count`, `sample` (first 20 IDs), and `figures` with before and after values. The saved result names the `batch`. The list groups batches in `batches`. Each proposal in `pending` has a `flag_id` for owner review. `incomplete` lists the runs whose records name no agent (`run_id`, `task`, `ts`, `why`). Accepted flags can return `similar` run IDs. A later matching explanation has `known_problem`.

A strike or its undo prints `{struck, already, costs_updated}` or `{restored, not_struck, costs_updated}`, each a list of run IDs; `costs_updated` is false when `aeon ledger build` must still run. `--list --json` prints `{struck: [{run_id, from, fault, reason, by, ts, decided_by, decided_key}]}`, where `from` is `strike`, `correction`, `cause` (what the CLI itself said), `unsigned` (a result that must be signed and is not) or `host` (left out with everything of its computer). `decided_by` is a name with its role, or Aeon; `decided_key` the fingerprint of the key that signed, or null. With the first decision `identity` tells the key that was made for the person.

## identity

`aeon identity list --json` prints `{identities, refused, require, recovery}`; `recovery` is null or `{name, fingerprint, number}`, the administrator's recovery key. An identity is `{name, kind, admin, model, fingerprint, public_key, method, keeping, vouched_by, ts, number, recovered, retired, here, label, move_before}`; `keeping` is software, own or chip, `here` whether this account can sign with it, `label` what the computer calls the key or null, `retired` is null or `{number, reason}`, and `move_before` is the month (`2027-04`) from which Windows does not open the key any more, or null: its person has to run `aeon identity rotate NAME` before. A record that is refused is `{number, event, run_id, by, why}`.

`identity create`, `rotate` and `recover` print the identity, with `said`, a list of lines for the person, when there is something to know: for example why it is a software key.

`identity lookup` prints `{asked, matches, notes, no_name, keyrings}`. A match has `source`: `ledger` with what an identity has, `host` and `state` (`active`, `retired` or `replaced`), or `keyring` with `{keyring, line, name, options, note, notice, fingerprint, method}`; each has `records`, `first` and `last`, what the key signed here. `notes` are sentences about two names for one key or one name for two; `no_name` lists keys that signed and that nobody has a name for; `keyrings` names the files that changed or can't be read.

With `--online` there is `online`, too: `{answers, not_asked, saved}`. An answer is `{source, kind, url, state, why, others, subkey_of, unread, key}`; `state` is `found`, `not found` or `failed`, with `why`; `others` counts keys with another fingerprint, which are dropped, `subkey_of` is the fingerprint of the main key that came for a subkey, or null, and `unread` counts lines without a key. `key` is null or `{fingerprint, method, name, line, checked}`, for an SSH key with `public_key`, or with `unusable`, why Aeon can't use it, and for a PGP key with `user_ids` and `more_user_ids`; `checked` is always false: names and user IDs are what somebody wrote there. `not_asked` is `[{source, why}]`. With `--save` there is `saved`, `{name, keyring}`, or `not_saved`, why not.

`identity source list` prints `{sources: [{name, kind, url, ts}]}`, where `kind` is `ssh` or `pgp`; `add` prints one of these as `added`, `remove` the name as `removed`.

`identity keyring list` prints `{keyrings: [{name, path, sha256, ts, notice, keys: [{line, name, options, note, fingerprint, method}], skipped: [{line, why}]}]}`; `attach` prints one of these as `attached`, `detach` the name as `detached`.

## host

`aeon host show --json` prints `{id, here, names, machine, revisions}`: `here` whether it is this computer, `names` every ID it had, `machine` the fingerprint of the key that signs for it or null. A revision is `{id, rev, ts, number, hardware, family, signed}`; `hardware` is `{system, board, bios, cpu, cores, threads, memory_gb, memory, gpus, disks, nics, os, missing}`, null where a part could not be read, with the reason in `missing`. `aeon host list --json` prints `{hosts, earlier, refused}`; `earlier` is null or `{to, by}`, the owner's word that the records up to that number are of this computer. The import prints `{brought_in, known, dropped}`.

Figures of a rating, profile or report have `host` when they are of one computer, and `hosts: {results, text}` when they put several together: say so. With `--by-host` `hosts` has instead one such document for each ID, and `no host` for what names none.

## tools

`aeon tools --json`:

```json
{"os_account":"a-3fa9c1","tools":[{"tool":"claude","version":"2.1.286","provider":"anthropic","os_account":"a-3fa9c1","this_account":true,"one_with_this":true,"account":"team-main","account_mark":"p-1b2c3d","signed_in":"yes","since":"2026-12-24T08:00:00Z","first_seen":"2026-12-20T08:00:00Z"}]}
```

`signed_in` is `yes`, `no` or `unknown`. `account` is the nickname the owner gave and
`account_mark` stands for the ID the tool states; both can be null. `since` is
since when the tool is signed in to this account, or signed out. `one_with_this` is
true for this system account and for those paired with it.

## doctor

`aeon doctor --json` prints `{chip, move}`. `move` lists the keys of this account that have to be moved in time, each `{name, fingerprint, move_before}` as in `aeon identity list`. `chip` is `{state, version, maker, keys, why}`; its `state` is ready, locked, absent, off, no-right, unfit, failed or no-answer; the others are null when unknown.

## config

`aeon config list --json` prints `{file, there, settings, wrong}`: the path of the settings file, whether there is one, and `wrong`, the lines that can't be used, each `{line, why}` with `line` null for the whole file. A setting is `{name, value, from, line, variable, about, said}`: `from` is variable, file, screen or default, `line` the one of the file, `variable` the name of the variable that goes before the file.

## setup

`aeon setup --check --json` prints what `aeon config list --json` does and `version`, `set` and `items`. `set` is false when an item is missing or wrong. An item is `{name, state, said, for, way}`: `state` is good, missing, wrong or note (nothing has to be done), `said` what there is, `for` what it is for, `way` the command or the act that changes it, or null.

## run record

`record.json` in a run's log folder, the `record` artifact of its events and its `end` record hold, each only when known: `{model_asked, model_used, effort_asked, effort_used, cli, cli_version, command, prompt, first_output_ms, output_bytes, files_changed, stdout_tail, stderr_tail, cause, cause_line}`. `cause` is ok, setup, permission, limit, provider, timeout, stopped, no change, failed or unknown.

`aeon run --explain RID --json` prints `{run_id, asked, happened, cause, line, fault, next, not_kept}`, with `log` and `left_out` when there are any. `fault` is setup, provider, record, model, nobody or unknown. `not_kept` names what the record lacks. `signed_records` lists the run's signed records in the ledger: `{number, event, name, kind, host, keyring, fingerprint, say}`, with `refused` and the reason in place of the key where the signature is not good.

## bench run

The runner rewrites `result.json` after every attempt. It contains `{suite, role, suite_hash, version, template, agent, model, provider, timestamp, trials, first_trial, answer_limit, refused_commands, timeout_s, partial, reason, error, effort, harness, fingerprint, host_id, attempts, review?}`. `host_id` names the computer as `ID#REVISION`, or is null. On interruption, `partial` is true and both `reason` and `error` explain the stop. A completed pass clears both fields.

The trial count is per task. The first trial number defaults to 1. Refused commands count as losses. When usage is missing, `cost_status` says "cost not known" and `usd` is null. The answer limit is for spend-cap accounting only.

Every attempt includes the role, and `cause` with the `cause_line` it was read from (see run record). An attempt lost to the setup has `harness` `permission` or `setup`. For reviewer batches, review gives recall, precision and counts of planted defects, matches, false alarms and invalid submissions. Batch totals combine judged attempts. A missing role in historical results means coder.

The raw harness records `{aeon, cli, cli_version, settings, settings_hash, edit_format, line_endings, test_command, shell, bash, context, grader_version}`. The fingerprint separates `{measurement, build}`. Only the measurement must match to pool observations. The build records the Aeon version and commit. Legacy harnesses use grader version 1. A missing settings hash stays unknown.

## bench import

The response gives `{imported, attempts_added, skipped_void}`. The tune state keeps attempts and summaries in `measurements`. Unplaced agents remain eligible for calibration. An interrupted recalibration records `last_partial` alongside the existing placement.

## bench schedule

Roster entries use `{agent, model, provider, tier, pace_ok}`. The plan is
`{policy, stopped, due: [{agent, model, provider, tier, reason, ready}]}`.

## bench report

Each group includes `{suite, role, version, agent, model, provider, trials, measurement, last_run, week, month, all}`.
A group with nothing but attempts that do not count has `measured: false` and `note: "not measured"`.

## profile

`{profiles: [{agent, model, tier, landed_rate, empty_diff_rate, n, tune, published, work}], routing, configs, config_routing, brief}`. `configs` are cells per `layer` ("real" from the ledger, "calibration" from data/calibration results), `task_type` (skill tags) and `config` (agent|model|effort|temperature): `{layer, task_type, config, n, newest}` plus, from 5 runs, `{passed, pass_rate, ci95, cost_per_pass, minutes_per_pass, failures}`, else `note: "too few runs"`. `config_routing` is `{approved: false, setpoint, prefer}`, where `prefer` maps each task type to `{layer, order}` (configs cheapest per pass first among cells whose low end meets the setpoint less 0.10).
A missing score can mean too few judged runs. `note: "not measured"` means that none of the agent's runs counts.
`setup_problems`, in the profile and in `brief`, is there only when runs of an agent failed by the setup at least three times in a row: `[{agent, runs, cause, line, first, last, next}]`.

## market basket

The cached index includes `{members: [{model, usage, resolve_rate, tokens_per_task, standard, p_i, weight}], dropped, held_price, P_std, as_of, review_date, aider_as_of, sources}`.
Use the as-of dates to judge freshness.

## market

```json
{"schema":1,"source":"aeon","date":"2026-01-01","tier":"coding-standard","in":0.000003,"out":0.000012,"models":["openai/gpt-5.4"],"input_ppm":3.0,"output_ppm":12.0,"standard":15.0,"range":[15.0,15.0],"prices":[{"model":"openai/gpt-5.4","source":"openrouter","date":"2026-01-01","weight":1,"input_ppm":3.0,"output_ppm":12.0,"standard":15.0}],"plans":[],"sources":[{"source":"openrouter","url":"https://openrouter.ai/api/v1/models","terms":"Public model list API, one unauthenticated GET per refresh","manual":false,"accepted":1,"flags":[],"prices":[{"model":"openai/gpt-5.4","source":"openrouter","date":"2026-01-01","input_ppm":3.0,"output_ppm":12.0}]}]}
```

Show and refresh share a snapshot. Check producer `source`, pricing `date`
and comparable `tier`. `models` lists contributors. `prices` gives each
model, feed, relative weight and dollar rates per million input and output
tokens. `standard` sums both rates. Top-level rates are weighted means,
`in`/`out` are per token and `range` spans model standards. `plans` lists
subscriptions. `sources` records feed URL, terms, whether it is a manual copy, accepted count, warnings and the dated prices it supplied; each price carries the `date` it was quoted.

## export

File excerpt with one representative agent row from `day.rows`. The file
contains `schema`, `generated_at`, Pacific `zone`, cutoff `date`, `coverage`,
`standard_price_per_task`, `day` and `week`. Each window has inclusive `start`, `end_exclusive`
and `rows`. Coverage reports ledger files, malformed and unknown events,
Git and market availability.

```json
{"agent":"Codex","runs":1,"landed":1,"landed_tasks":1,"failed":0,"stalled":0,"retried":0,"dead":0,"land_pct":100.0,"tokens_in":120,"tokens_out":80,"median_seconds":30.0,"added":8,"removed":2,"tests_added":1,"landed_lines":10,"quota":[{"window":"weekly","resets_at":"2026-01-07T00:00:00Z","used_pct":40.0,"points":2.0,"reasons":{}}],"quota_points":2.0,"cost_usd":1.0,"usd_per_landed_task":1.0,"usd_per_landed_line":0.1,"tokens_per_landed_task":200.0,"tokens_per_landed_line":20.0,"market_standard_usd":15.0,"market_usd_per_line":0.1,"standard_price_per_task":null,"reasons":{}}
```

Beyond history, distinguish landed attempts and their percentage from unique
tasks. Failed and stalled counts can overlap. Retried and dead classify
outcomes. Read token totals, median runtime, tests added and landed churn
(added plus removed). Quota pools show latest use and points consumed.
Token ratios use landed tasks or churn. No value ratio or z: Aeon ranks
no agent. Check `reasons` for unavailable fields.

## prompt compile --json

`{task, tier, level, template_version, prompt_class, edit_format, reasoning_budget, words, max_words, prompt}`; refused (exit 2): `{task, tier, refused: true, advice: "split"|"route-up", route_to, reason, prompt_class}`.

## prompt ab --json

`{min_n, rows: [{agent, model, templates: {ID: {n, landed_rate, landed_ci95: [lo, hi], empty_diff_rate, empty_diff_ci95, lines, usd, usd_unknown, lines_per_dime}}, tiers: {T1|T2|T3: {candidates, winner, decided, min_n}}}]}`.

## prompt select --json

`{agent, model, prompt_class: "kind/scope/context/checkable"|null, tier, template_version, level, applied, prompt_file, selected: {tier, template_version, level}, refused, probation, context_advice, why: "override"|"winner"|"calibrated"|"only"|"random"}`. `tier`/`template_version`/`level` are what was compiled into `prompt_file`, or `"advisory"` when nothing was (`refused` is the compiler's refusal, if any). `context_advice` is the model's `tune.context_best` pick (`{setting, pass_rate, usd_per_pass, ci95, at, applied: false}`) or null: advice only, never applied; with --env it adds the lines DISPATCH_CONTEXT_ADVICE=SETTING and DISPATCH_CONTEXT_APPLIED=0. `aeon prompt set` prints `{agent, state}` (the agent's tuning-state.json entry).

## prompt tune-step --json

`{dry_run, window: [20, 30], dead_band: 0.05, rows: [{agent, model, metric: "landed"|"lines_per_dime", setpoint, judged, frozen, level, action: "waiting"|"frozen"|"probation"|"held"|"changed"|"unknown", why?, window?, measured?, ci95?: [lo, hi], error?, terms?: {p, i, d}, old?, gains?}]}`. A change also writes `{ts, event: "prompt_level", agent, model, old, new, error, p, i, d, n, ci95, metric, setpoint, measured}` to records/prompt-events.jsonl. The hourly report's `prompt_levels` is `{rows: [{agent, model, level, tier, level_tier, frozen, last_change}]}`: `tier` is the tier of the prompt last dispatched (null = advisory), `level_tier` the tier the level maps to. With no data the level is 8 (T3).

## bench verify --json

`{suite, role, version, hash, ok, tasks: [{task, role, snapshot: {checks, example}, answer: {checks, example}}]}` for coder suites. Reviewer suites give review scores for the blank submission and reference findings.

## tune --json

`{dry_run, setpoint, now, rows: [...], retune: [{agent, was, now}]}`; a dry run adds `plan: {setpoint, max_usd, agent, model, all_due, calibrations: [PLAN], refused: [PLAN]}`, `approval_token` (null when nothing calibrates) and `approve_with`; a real pass adds `approved`. PLAN: `{agent, model, attempts, effort_sweep_attempts, est_tokens, est_usd, max_usd, quota_used_pct, quota_share_pct, suites, refused?}`. Rows may be `refused` (`refused`, `plan`). Results rows carry `unit: "task"`, `outcome: "pass"|"fail"|"unresolved"|"no set"`, `attempts_judged`, `suite`, `hashes`; `tune` gains `stability: {old_tier, target, held}`, `last_move`, `pending_move`; With the effort sweep, `tune` gains `effort_cutoffs` keyed by model: `{low_max, high_min, held, boundaries: [{below, above, at, ci95, held, higher_effort_rate_there, fit}], seed, top_p, top_k, cheapest_overall, tasks_per_effort, at}`; cost gains `unknown_usd_attempts`, `charged_usd` (and `error` in the ledger record). Harness kinds add `provider` and `browser`. A context sweep's PLAN is `{agent, model, kind: "context_sweep", tiers: [{tier, template}], grid, settings, tasks, trials, attempts, est_tokens, est_usd_per_attempt, est_usd_priced, est_usd, max_usd, quota_used_pct, refused?}`; its row action is `would sweep context` / `context swept` (`context_best`), and `tune.context_best` (keyed by model) holds the chosen setting, its pass rate, dollars per pass, Wilson interval, the paired per-task difference to the top setting, every setting's row, the fingerprints per setting, the cost, and applied (always false). Row actions: `calibrated` / `would calibrate` (`why`: "new agent"|"model changed", `tune`), `probation` (`done`, `need`, `max`, `landed`, `tier`, `limits: {stall_minutes: 15, cross_repo: false, review: "every"}`), `graduated`, `demoted`, `stuck` (`probation_rate`, `n`, `alert`, `tune`), `recalibrated` / `would recalibrate` (`tier_changed`, `tune`), `not due` (`reset`, `calibrated_at`). `tune` is tuning-state.json `agents.X.tune`: `{model, suite, suite_version, calibrated_at, tier, template, level, rate, results: [{tier, template, pass_rate, n, passed, ci95, harness: {KIND: count}}], cost: {tokens: {in, out}, usd, attempts, harness}, status: "probation"|"graduated"|"stuck"|"partial"|"imported", partial?, reason?, last_partial?, retune, alert?, probation: {tier, since, need, max, demotions, t3_failed, limits}|null}`. Each change is `{ts, event: "tune", action, agent, model, ...}` in records/prompt-events.jsonl. `aeon profile --json` profiles gain `tune` and `brief.tune` (rows of agent, model, tier, template, level, status, calibrated_at, rate, gains, retune, probation).
