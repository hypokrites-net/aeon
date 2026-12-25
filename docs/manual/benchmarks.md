# Benchmarks and own tasks

[Manual](README.md)

## Contents

- [Queue tags and model tiers](#aeon-queue-taglist-and-model-tiers)
  - [Benchmark mode](#benchmark-mode)
  - [Timed ratings](#timed-ratings)
  - [Continuous ratings](#continuous-ratings)
  - [Benchmark logging](#benchmark-logging)
  - [Tuning an agent](#tuning-an-agent)
  - [Prompt type and size](#prompt-type-and-size)
- [Own tasks](#own-tasks)

## `aeon queue tag|list` and model tiers

Every queue row (tasks/<Agent>[.started].json in the state dir) carries `tags`, its prompt
class: `kind` fix|feature|test|refactor|docs|port, `scope`
function|file|files|cross-repo, `context` self-contained|read|explore,
`checkable` failing-test|new-test|review. `aeon queue tag TASK --kind K
[--scope S] [--context C] [--checkable X] [--root DIR]` validates and writes
them (unknown values and keys are rejected, nothing is written); fields not
given keep their earlier or inferred value. An untagged row's tags are
inferred from its `files` count and its brief's words and marked
`"inferred": true`. `aeon queue list [--agent X] [--root DIR] --json` prints
each row's tags, its agent's `tier` and `model`, and `split_or_route_up` when
the scope is wider than the tier takes (T3 function, T2 file, T1 cross-repo).

Tiers come only from ledger data (src/prompt/tiers.rs): over an agent·model's
newest 20 finished runs, T1 needs landed rate >= 0.70 and empty-diff (exit 5)
rate <= 0.10, T2 >= 0.40 and <= 0.25 (`THRESHOLDS`, one table); else, and
below 5 runs or with no data, T3. `aeon profile --json` gives each profile
`tier`, `landed_rate`, `empty_diff_rate` and `n` (and `work.recent`).

`aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--template ID] [--repo DIR] [--root DIR] [--json]`
compiles the row's brief into a tier prompt from the newest template in
templates/prompt/<tier>-v<N>.md: T1 the brief unchanged; T2 at most 300 prose
words with the row's first `files` entry and its `test` file inlined
(search-replace edits, medium reasoning); T3 at most 150 words, the same
inlining plus a worked example, edits by the agent's own tools and a low
reasoning budget. Words in fenced code blocks do not count. T2 and T3 leave
out the brief's headings and nothing else. Only files inside `--repo` are
inlined. The tier is --tier, else --level (0-3 T1, 4-6 T2, 7-10 T3), else the
agent's measured tier. `--json` gives `template_version`, `prompt_class` (the
tags), `tier`, `level`, `edit_format`, `reasoning_budget`, `words` and
`prompt`. A task wider than the tier, over its word limit, or whose file
cannot be inlined exits 2 with `advice` `route-up` or `split` and `route_to`;
no prompt is ever truncated.

Prompt recording and A/B (src/prompt/ab.rs). Run records carry
`prompt_class` (kind/scope/context/checkable), `tier` and `template_version`:
`aeon prompt select --agent X --model M [--task T] [--prompt-out FILE] [--repo DIR] [--root DIR] [--env] [--json]`
prints them for dispatch (`--env`: DISPATCH_PROMPT_CLASS, DISPATCH_TIER,
DISPATCH_TEMPLATE_VERSION, DISPATCH_PROMPT_LEVEL, DISPATCH_PROMPT_APPLIED,
for the dispatcher to put in the run's `end` record). With
`--task` and `--prompt-out` it compiles the task at the selected tier and
template and the agent·model's level (frozen, else the PID's, else 8 = T3
with no data) and writes the prompt to FILE (DISPATCH_PROMPT_FILE,
DISPATCH_PROMPT_APPLIED=1); tier, template and level are labelled only then.
Otherwise (no file asked for, or the compiler refused) they read `advisory`
and APPLIED=0. The selection itself is in `--json` `selected`. `aeon prompt ab [--agent X] [--root DIR] --json` compares
each agent·model's templates on landed rate, empty-diff (exit 5 or an empty
diff verdict) rate and lines per dime (landed lines / (usd × 10); null when a
run's cost is unknown), each rate with n and a Wilson 95% interval. Only
judged runs count (a final outcome; a run held for review is not a failure),
read from the live ledger and its archive. A template wins only when every
candidate of its tier has n >= 10, its landed interval lies wholly above each
other's (no overlap) and its empty-diff rate is no higher; the winner is kept
in tuning-state.json (per agent: tier, template, level, override, winners by
`model|tier`, history) and logged to records/prompt-events.jsonl, and dropped
again (`prompt_ab_winner_dropped`) when later runs make the intervals overlap.
Calibration picks (`aeon tune`) are kept apart, under `calibrated`, below a
winner. Until a winner, each run's arm is drawn from its run id
(`prompt select --run-id ID`, a stable hash): randomised, not alternated.
`aeon prompt set --agent X [--model M] [--template ID] [--level N] [--clear]`
is your override: honoured over winners (a template sets its tier); with
`--model` it applies to (and `--clear` clears) that model only; written to the
history and to the ledger events. `prompt compile` uses the
selection unless `--template` is given.

Scaffolding PID controller (src/prompt/pid.rs). `aeon prompt tune-step
[--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json`
decides per agent·model on a window of judged runs (final outcome, by run id,
archive included): the newest 30 dispatched at the current level since it was
set, at least 20, and 20 new ones since the last decision. The landed rate is
stratified by task scope (each scope weighted by its share of the
agent·model's judged runs), so a change in task mix does not move it. `lpd` is
the ledger's L/10¢ over the window (Σ lines / (Σ usd × 10), lines = code + 0.5
× test alive at the newest survival check in records.db, else the outcome's);
a run of unknown cost makes it unknown (no move), never $0. The level moves
one step only when the Wilson 95% interval (lpd: a ratio-estimator interval)
excludes the setpoint: below it = more scaffolding; above it = less, only
while the lower level is not known to cost more per landed run (0.7 is a
floor). EWMAs of landed and lpd are kept apart (`ewma_landed`, `ewma_lpd`) for
display. The setpoint defaults to a 0.7 landed rate (`lpd` needs
`--setpoint`, its error is relative). The output is a scaffolding level 0-10, which
picks the tier (0-3 T1, 4-6 T2, 7-10 T3) and with it the template. The gains
are fixed and gentle (P 3, I 0.5, D 0.5; integral within +-0.6); errors within +-0.05 hold; the
push must also reach 0.5; the integral is held while the level is at 0 or 10
pushing outward. The loop is frozen while the agent·model is on a tune
probation. State is in
tuning-state.json (`agents.X.pid.MODEL`); each change is an `event=prompt_level`
record (agent, model, old, new, error, p, i, d) in records/prompt-events.jsonl
and the agent's history. `prompt set --agent X [--model M] --level N` freezes
the level (per model with `--model`) until `--clear`. The hourly report carries `prompt_levels`.

### Benchmark mode

`aeon bench run` and a real `aeon tune` pass
(`--approved TOKEN`) run only with `--mode benchmark`; normal use monitors and
controls and never starts a bench, calibration or tune run. `aeon tune show
[--agent NAME] [--root DIR]` (MCP `tuning`) serves the stored tuning parameters
on request; Aeon never applies them. No output ranks agents or failures:
measured numbers are listed by name.

A benchmark attempt keeps its `cause` and `cause_line` ([Why a run
failed](runs.md#why-a-run-failed)). One lost to the setup is not the model's failure,
and three of them in a row end the pass. Grok and agy get the exact test commands
in the prompt. They can append `; echo EXIT:$?`. A command refusal ends the
attempt and appears beside the score as a loss. Use `--trials 1` for a single
trial per task on any suite. See [benchmark grading](../../bench/README.md#grading-and-statistics)
for context settings, usage reports and the spend cap.

### Timed ratings

Use `bench rate --mode benchmark --agent NAME [--model M] [--effort E]
[--role coder|reviewer|tester|ui-docs] [--minutes N] [--parallel N]
[--max-usd D] [--seed S] [--json]` with the Aeon executable. For example,
run `bench rate --mode benchmark --agent Codex --role coder --minutes 5`
to spend up to five minutes on coding. The defaults are ten minutes, all
verified roles and three simultaneous attempts (one to six). Monitoring
never starts a rating. The same headless clients and effort support as
`bench run` apply. Without a model, Aeon looks for the registered default,
then the latest recorded model. Codex, Grok and Gemini-AG can also use their
own default. For an OpenRouter client with neither record, supply a model.

Aeon checks the local hold list and refuses a known active quota window
below 5% remaining. It prints a seed, expected task count and estimated
dollars on stderr before the first call. Estimates use past medians for
that model, falling back to one minute and $0.05 per task. The spend cap
includes setup. Each pending call reserves at least $0.05, and unknown
costs count as $0.05. Aeon stops at the cap as costs arrive. Providers can
bill more than the reservation before reporting usage.

A single unscored file edit checks setup. A launch, login or edit failure
ends the run with `setup problem`. After setup, each role starts near the
middle and moves up after a pass or down after a miss. Difficulty uses task
size until ten judgements are available, then smoothed pass rates. Each
task appears at most once per run. Tasks seen by the model in its last
three ratings wait until fresh tasks run out. Reuse the seed with the same
history and completion order to replay choices. The clock includes setup
and grading. At expiry Aeon stops outstanding attempts and reports their
count. Interrupted attempts and provider errors carry no score.

Each role gets a score on a 0–100 scale (estimated chance in percent of
passing a reference task), a 95% interval, judged count, median time and
known token and dollar totals. Below 30 judgements the result stays early,
including when a smaller set runs out. Grades A, B, C and D start at 90,
80, 70 and 60. Lower scores get F. A comparison with the latest rating
of another agent labels a shared role different only at two-sided p < 0.05.
`--json` writes one object with the estimate, seed, status, stopped count,
attempts and roles. Ratings stay in the state's `bench/rating-*` folders,
separate from suite reports.

### Continuous ratings

Use `aeon rating [--agent NAME] [--role R] [--history] [--json]` in normal
mode. It reads local state and never calls a model. Each row covers one
agent, model, model version, effort and role. Previous versions remain
visible. The complete model name is kept, including any embedded version.
A missing `model_version` stays unknown. A suite version identifies the
tests and has no bearing on the model version.

The test, real-work and combined scores use the timed rating's 0–100
reference-task scale and central 95% interval. Each task's weight halves
every 14 days, so older results still contribute with more uncertainty.
Timed tests retain their recorded difficulty. Complete suite runs and work
use reference difficulty. Repeated trials share one task's weight. Setup,
stopped attempts, void runs and partial suites are excluded.

Real work joins ledger events by `run_id`. On the `outcome` event, `landed`
counts as a success. A `rejected`, `reworked` or `failed` result counts as a
failure only with `agent_fault: true` or both `cause: "agent"` and
`cause_confirmed: true`. The report counts other failures as unclear and
gives them zero weight. Small, medium and large tasks weigh 1, 2 and 3
respectively, defaulting to 1. Unchecked work gets half weight. Set
`checked` explicitly or record a review verdict, check result or undo check.

Value divides the size of checked landings by total recorded real-work
dollars and by weekly quota percentage points, independently. Missing or
zero denominators show as `-` (JSON null). Neither cost affects the score.
The change test compares the past seven days with the preceding 28 days
using the first judgement of each task. It reports improvement or decline
only with 30 judged tasks on each side and two-sided Fisher p < 0.05.
Below 30 total judged tasks the report gives the shortfall and suggests
an explicit benchmark command. Monitoring never starts it.

`--history` lists the observations in time order. New state-directory
benchmark passes save one event per task under `records/ratings`. Work
uses the existing outcome records. Replaying these records at the same
time gives the same ratings. Older runs are read directly from their
`bench` folders when no corresponding event stream exists.

### Benchmark logging

What a pass does while it runs goes to stderr, one line each as it happens;
stdout holds only the result, the same at every level. `--log LEVEL`
of `aeon bench run` and `aeon tune` chooses how much, in lower or upper case;
without it the variable `AEON_LOG` does, and without that it is `error`. Each
level adds to the one before it:

- `off`: nothing.
- `error`: attempts the harness lost, and why a pass stopped.
- `warn`: retries, waits for `--pace`, unknown cost, 80% of `--max-usd` used.
- `info`: start and end of the pass, start and result of each attempt (pass or
  fail, time, tokens, cost). A wrong answer is a result, not an error.
- `debug`: the settings used, files, exit codes and how an attempt was graded.
- `trace`: programs started and ended, and the time of each step.

A line reads `TIME LEVEL AGENT·MODEL·EFFORT TASK n/N KIND: REASON [LOG FOLDER]`.
No level prints prompts, answers, hidden tests, keys, environment values or
what a provider sent back. (`aeon run --log DIR` is another flag: the folder
for the run's log files.)

### Tuning an agent

`aeon tune --agent X [--model M] [--setpoint V] [--dry-run] [--root DIR]
[--json]` finds the tier an agent works well at. Each tier has its own set of
small graded tasks with known answers and hidden tests:

| Tier | Set in `bench/` | Tasks |
|---|---|---|
| T3 | `calibration-rust.json` and `calibration-t3-py.json` | 20 in Rust, 5 in Python, one function each |
| T2 | `calibration-t2.json` | 18 in Rust, 4 in shell, one file each |
| T1 | `calibration-t1.json` | 21 small Rust crates of 3-5 files |

Each set runs through `aeon bench run --mode benchmark --suite S --template ID
--trials 3 --timeout 600`. The prompt compiler makes each attempt's prompt from
the tier's oldest template (T2 and T3 inline the file and one visible example
test, never the answer or the hidden tests). The agent's own program starts
without a screen (Codex `exec`, Grok `--prompt-file`, Gemini-AG `-p`, `*-OR`
aider `--message-file --yes-always`). An agent with no known way to start so,
or without a model, is refused. For aider the model settings
`config/aider-<slug>.model.settings.yml` in the state folder apply when they
exist (else the same file under `tools/`).

A task is passed when two of its three trials are. Attempts the harness
spoiled (`harness`) are kept apart. A pass is void when more than 10% of its
attempts were spoiled, a task has fewer than two judged trials or fewer than 20
tasks were judged. Its tokens and dollars go to records/calibration.jsonl all
the same.

Tuning starts at T3 and climbs to T2 and T1 while the tier just measured
passes: the Wilson 95% interval's low end reaches the setpoint (0.7) less 0.1.
The highest tier that passed (else T3), its template and its level (T1 2, T2 5,
T3 8) go to tuning-state.json (`agents.X.tune`, tier, template, `calibrated`,
`pid.MODEL`) and the profile (`tune`).

Then probation: the judged runs dispatched after it started, at that tier with
tighter limits (watchdog stall 15 min, no cross-repo, every run reviewed) and
the PID frozen. From 10 runs a later `tune --agent X` graduates the agent once
the interval's low end reaches the setpoint less 0.15, drops a tier once its
high end is below the setpoint, else waits; at 30 runs the rate decides
(setpoint less 0.075). A second probation failed at T3 stops the loop (status
`stuck`, an `alert` for you) until the model changes. Every step is an
`event=tune` record in records/prompt-events.jsonl. A model in the run records
other than the calibrated one marks the agent for tuning again.

`aeon tune --all --due`, run as often as you like, first tunes in full every
agent the run records name that was never tuned (skipping agents held off in
`config/off.json`). Then it measures each tuned agent again whose weekly quota
was reset after its last calibration, at its tier and, when that passes, the
tier above. A change of tier starts a probation of 5 runs. Agents with a new
model are tuned in full and listed under `retune`.

A real pass costs tokens, so it needs your yes. `--dry-run` starts and writes
nothing. It prints the plan and a token for `--approved`, which holds for 24
hours and only for that plan. A refused token names its reason.

### Prompt type and size

`aeon tune --agent X --model M --prompt-sweep --dry-run --root DIR`
plans a sweep for coder, reviewer, tester and ui-docs. Use `--role reviewer`
to limit it to one role. Review the attempt count and estimated spend before
replacing `--dry-run` with `--mode benchmark --approved TOKEN`. A full grid runs
31,200 attempts across the two T3 coder suites and the three role suites.
The [reviewer suite](../../bench/README.md#reviewer-suite) has 100 tasks across six
languages, with 40 small, 40 medium and 20 large diffs. Ten are clean.
The [tester suite](../../bench/README.md#tester-suite) has 100 tasks in Rust,
Python, JavaScript and Bash, with 40 small, 40 medium and 20 multi-file
tasks. Ten check that tests accept correct refactorings.
The [UI and docs suite](../../bench/README.md#ui-and-docs-checker-suite) has 100 tasks
with the same size distribution. It includes 60 audits (ten clean), 20 writing
tasks and 20 repairs. All grading uses local machine checks.
The usual quota, hold, stop-file and OpenRouter spend limits apply.

Each role gets short instructions, a detailed spec, a spec with examples
and a checklist, each with and without a visible test. Coders get the public
example, reviewers and UI/docs agents get a findings or page schema check, and
testers get the compile-and-run script. Grading stays the same in both arms.
The size targets are about 2k, 8k, 32k and 128k tokens including the brief.
The last step stops at the model's `context_window`. The sweep reads
model-specific limits in `config/models.json` or `config/capabilities.json`
before falling back to the agent's `limits.context_window.value`. An unknown
window or a required brief that cannot fit prevents a launch.

The bench adds public source snapshots and deterministic CI history.
It estimates three bytes per code token and one per digit or separator in
the history. The entire rendered prompt has a conservative UTF-8 byte cap
equal to the window in tokens. Provider wrappers, tool calls and generated
output are outside this measurement.

`agents.X.tune.prompt_sweeps[M][role].cells` records first-try accuracy,
the three repeat rates, their sample standard deviation, the Wilson 95%
interval for judged attempts and charged dollars. Harness errors are
excluded. Highest accuracy wins, then lowest deviation, then lowest cost.
Only a completed sweep updates `agents.X.tune.prompt_best[M][role]`.
`prompt select` uses this template, test visibility and size for the queue
role (default coder) unless you override the template. Dispatch
uses the row's actual files for context, rechecks the window and refuses
to truncate a required brief or test.

## Own tasks

`aeon bench book add --from FILE.jsonl --out DIR` checks tasks you wrote yourself and adds them to a private book.

See the [private book guide](../../bench/book/README.md).
