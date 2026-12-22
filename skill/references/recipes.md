<!-- SPDX-License-Identifier: BSD-3-Clause -->

# Queue to landing (D79)

Replace uppercase placeholders. ROOT is the state dir, LOGS the
run log directory and DIR a fresh attempt directory under LOGS. Use absolute
paths when switching worktrees. Check the [rules](rules.md) first.

## Dispatch one task

Reserve the files and machine slot. Record task start, role and base.
From the assigned worktree, run the approved worker with a scoped brief
and checks. Use a unique RID for each attempt.

`aeon run --agent NAME --task TASK --run-id RID --log DIR --prompt FILE --role code --size medium --timeout 1800 --error-pattern APIError --accept "timeout 600 cargo test --locked" -- PROGRAM FILE`

The wrapper archives FILE. Adapt the final argument to pass the brief to
the worker separately. Use only a trusted acceptance command. It runs in
Bash even after worker failure, outside the worker timeout. Reserve time
and an isolated build directory for it.

## Refill a queue

1. Run `aeon runs --json --root LOGS`. Match each `task` and `run_id`
   against active work to avoid duplicate attempts. Send finished work
   for review and investigate stalls before replacing a worker.
2. Run `aeon queue list --agent NAME --root ROOT --json`. Pick an
   unclaimed task within budget. Check its `tier` and `split_or_route_up`.
   If true, split the task or choose a more capable worker.
3. If the queue is empty, add approved backlog rows to the agent's queue
   in the state dir's tasks/ (`aeon record file`). List again to verify the rows, then
   reserve and dispatch the next fitting task.

## Review a run

Run `aeon run --summary DIR --error-pattern APIError` with the same
error patterns used at launch. Match `run_id`, inspect `exit_code` and
`flags`, then read the diff, REPORT.md if present and the separate exit
line in acceptance.log. A closed run can still lack a verdict.

Rerun checks independently and verify that undoing the fix fails the new
test. Append a verdict event to the run's ledger.jsonl and record its
end and outcome with `aeon record event JSON`. Return incomplete work to the queue. After
a reviewed green landing, run `aeon ledger build --root ROOT` and
`aeon ledger survival --root ROOT --repo REPO --budget 1200` to update
line counts and survival.

## Read pace and value

- Run `aeon report hourly json --root ROOT`. In `pacing`, compare each
  agent's `pct` with `target`. A positive `gap` means spending ahead of
  pace. At 84 hours, 40% used is ten points below target. Prefer that
  pool for fitting work after checking freshness and all limits.
- Run `aeon ledger cost --json --root ROOT` to rebuild costs. Each task's
  `true_usd` includes failures and its share of orchestration. A positive
  `unknown_runs` means the total is incomplete.
- Run `aeon ledger report --json --root ROOT`. Compare `l_per_10c`
  (lines per ten cents) and `value` (1 means market rate) for similar
  work at the same age. Prefer 30 or 90 days of survival when available.
  Treat null as unknown.
