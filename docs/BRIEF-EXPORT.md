# Efficiency snapshot v1

Run from any folder; the output directory must exist and should be private.

    aeon export --brief FILE --day 2026-03-09

The optional date is the **morning of the report**. It defaults to today in
America/Los_Angeles. In this example the day is March 8 and the week is
March 2 through March 8 inclusive. Both end at midnight starting March 9.
The exporter uses US Pacific daylight saving rules from 2007 onward. March 8
in this example lasts 23 hours.

The command reads the state dir (`AEON_HISTORY_DIR`, else `.aeon` under
LOCALAPPDATA or HOME): sorted `records/*.jsonl`, with corrections replayed,
and the [history configuration](../README.md) in `history.json`. Configure trusted Git trees for landed lines and monthly
prices for plans. Each export scans local main again and leaves the UTC
history journal alone. Session estimates never replace corrected end tokens.
The report date's [market archive](MARKET.md) in `market/archive`
takes precedence over `market/prices.json`. Only a matching dated
Aeon v1 coding-standard snapshot qualifies. Export never refreshes prices.

## File and freshness

One compact UTF-8 JSON object plus LF, at most 1 MiB, written privately to
a sibling temporary file, flushed and atomically renamed. Use a local file
system that enforces Unix permissions or Windows ACLs. A failed write leaves
the previous snapshot in place. Identical inputs including the generation
instant yield identical bytes. Each invocation samples the clock afresh.

| Top-level key | Meaning |
| --- | --- |
| `schema` | Integer 1 |
| `generated_at` | RFC 3339 UTC generation instant |
| `date`, `zone` | Report date YYYY-MM-DD and America/Los_Angeles |
| `day`, `week` | Objects with local date strings `start`, `end_exclusive` and an array `rows` |
| `coverage` | Counts `ledger_files`, `malformed`, `unknown_events`, flags `git` and `market` |

Readers should check schema, report date, both bounds, generation age and
coverage before consuming a snapshot. A backfill can be freshly generated
for an old date. Zero files, malformed records or absent sources can leave
coverage incomplete. An unreadable configured input fails the command.

## Rows

Rows sort by `agent` and include Claude, Codex, DeepSeek-OR, Gemini-AG,
Grok and other observed agents. Each unavailable figure is JSON null with
a string in the same object's `reasons` map keyed by the field name.
For example, a plan missing its rate has `"cost_usd":null` and
`"reasons":{"cost_usd":"missing monthly rate", ...}`. Measured zeros
remain numeric. Ratios require positive denominators.

| Fields | Definition |
| --- | --- |
| `runs` | Ends and task-ends by local end date |
| `landed`, `retried`, `dead` | Classified runs. Superseded runs and non-landed targets of fix_of are retries. Failed or dropped outcomes and failed verdict outcomes without a result count as dead unless revised. Without any classification for ended runs these counts are unknown. |
| `land_pct`, `landed_tasks` | 100 times landed divided by all runs, and distinct landed task IDs over the entire window |
| `failed` | Failed, dropped or dead results, or absent result with nonzero exit or failed verdict outcome. Can overlap retries. |
| `stalled` | Explicit stalls, starts in the window still missing an end after two hours, or clean exits without an outcome after twelve hours, measured at the window end. Open starts do not contribute to runs. |
| `added`, `removed`, `tests_added`, `landed_lines` | Local main by Pacific commit date using Aeon attribution and exclusions. Churn is additions plus removals, including tests once. |
| `tokens_in`, `tokens_out`, `median_seconds` | Complete end totals per direction, and median wall_s with duration_s fallback. Recomputed over the whole window. |
| `quota` | Array per window and reset with `window`, `resets_at`, latest `used_pct`, `points` and `reasons`. Points need two or more nondecreasing readings in the window within one reset. A manual weekly reading can use a known enclosing reset. |
| `quota_points` | Sum across weekly pools only if each has a delta. No interpolation across resets. |
| `cost_usd` | All ended attempts including retries. Explicit end cost takes precedence over the matching run balance. Plans estimate monthly USD times 12/52 times weekly points divided by 100. |
| `usd_per_landed_task`, `usd_per_landed_line` | Complete window cost divided by distinct landed tasks or churn |
| `tokens_per_landed_task`, `tokens_per_landed_line` | Total input plus output divided by the same denominators |
| `market_standard_usd` | Market standard for one million tokens each way on the report date |
| `market_usd_per_line` | Market input and output rates applied to historical tokens per line from landed ledger outcomes with tokens and positive churn before the report date. Prefer fresh_in to in here. |
| `standard_price_per_task` | Dated basket USD per solved SWE-bench Verified task, also exported at the top level. Null if unavailable. |

Sigma is the sample standard deviation of those log ratios across known
agent-days in the preceding 14 complete days. A reader should use 1 when fewer
than five samples qualify or the sample has no spread. Missing market or
cost inputs still leave z null.