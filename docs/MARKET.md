# Aeon market

Run once a day, from any folder. Supply the local report day with
`--date YYYY-MM-DD` when it differs from UTC. No scheduler is installed.

    aeon market refresh
    aeon market show --json
    aeon market refresh --saved quotes --date 2026-12-16

The default root is `market` in the state dir; `--root DIR` names another
market folder. Refresh writes `archive/YYYY-MM-DD.json` under it, then
`prices.json`, using a temporary file and rename for each.
Ordinary refresh reuses the day's archive. Explicit `--saved DIR` rebuilds
the day from scratch and replaces that day's snapshot on success. Include
all manual selections for that day. Show reads the current file offline.

## Sources and saved input

Refresh uses system curl on PATH for the public OpenRouter models API
and the LiteLLM MIT price table on GitHub. Each GET has a 25 second
timeout and a 16 MiB input limit. No credentials or curl config required.
Save the original JSON as `openrouter.json` or `litellm.json` to override
a download. Add `--offline` to `--saved DIR` to skip missing feeds entirely.

All page sources are manual by policy. Refresh prints each missing page's URL
and filename to stderr. Check its terms, open the page and copy the indicated
visible cells into UTF-8 text files in DIR. Use the exact labels, units and
order in [the small example selections](../tests/fixtures/market/).
Whitespace is flexible. Save selected text only, up to 8 KiB per page.
Whole HTML, unrelated columns, ambiguous units and unfamiliar layouts fail
closed. The examples use illustrative amounts.

| File | Selection |
| --- | --- |
| anthropic.txt | Name, Input and Output headers and one Sonnet row, excluding description and cache cells |
| openai.txt | Per-million heading and first three standard short-context columns for one model |
| google.txt | Gemini model ID, standard paid tier heading, input and output labels and short-context text prices |
| xai.txt | Grok ID and labelled token prices |
| deepseek.txt | Pro column with peak cache-miss input and peak output |
| mistral.txt | Mistral Large per-million example sentence from pricing FAQ |
| subscriptions.txt | Claude Pro monthly billing and/or Max monthly price and usage limit selections |

Replay all examples from the Aeon checkout without touching the state dir.

    aeon market refresh --offline --saved tests/fixtures/market --root target/market-demo
    aeon market show --json --root target/market-demo

## Method and schema 1

The initial coding-standard tier is a curated comparison, with no automatic
classification of new models. Review exact IDs and LiteLLM aliases in
`src/market/mod.rs` when releases change. Sonnet 4.6 and 5.5, GPT-5.4 and
GPT-6.2 Sol each have weight 1. Gemini 3.1 Pro Preview, Grok 4.7, DeepSeek
V4 Pro and Mistral Large each have weight 2. This gives each provider two
votes at full coverage. Missing models lose their weight. A single quote
has a zero-width range. Provider selections take priority over OpenRouter,
then LiteLLM, so repeated coverage of a model adds no weight.

* `date`, `source` (aeon), `models` (IDs), `in` and `out` are the
  cache fields. Both rates are USD **per token**; the reports multiply each
  by the corresponding tokens per landed line.
* `prices` records model, source, weight, input_ppm and output_ppm in USD
  per million, and standard in USD for one million of each direction.
  Top-level input_ppm, output_ppm and standard are weighted means over
  the same models, each sum divided by total accepted weight. `range`
  contains minimum and maximum model standard rates. `tier` identifies the set.
* `plans` records monthly USD, relative usage and reset windows separately.
  Subscription limits do not imply token prices.
* `sources` lists attempted sources with URL, terms, accepted count before
  deduplication across feeds, and flags. Inspect stderr even on failure.
  Both directions must be within $0.001–500 per million and plans within
  $1–1000 per month. Repeated OpenRouter IDs, malformed prices and failed
  layouts are excluded. With no valid comparable price refresh fails
  and preserves prior data.

## Saved benchmark copies

`aeon profile` reads the published Terminal-Bench and METR results from
`benchmarks/<source>/YYYY-MM-DD.json` under the state dir. Each UTF-8 JSON
copy holds `source`, `url`, `fetched_at` (RFC 3339) and `body` (the original
text as a string). You save the copies yourself: nothing fetches or updates
them, and they do not affect basket prices. The newest coding.json says which
rows belong to a model:

```json
{
  "vendor/m-2": {
    "terminal_bench": {"agent": "Shell", "model": "M-2"},
    "metr": "M-2"
  }
}
```

* `terminal_bench` matches both agent and model exactly and reports the best
  matching accuracy as a fraction dated to the copy day. The provisional
  [Terminal-Bench](https://github.com/laude-institute/terminal-bench)
  raw GitHub JSON layout is an array of objects with `agent`, `model` and
  numeric `accuracy` in percent (1 means 1%). The Epoch AI archive
  member `terminalbench_external.csv` uses `Agent`, `Model version` and
  `Accuracy mean` already in the range 0–1.
* `metr` reports the positive finite 50% horizon in human minutes, dated
  to the model's release. The [METR CSV](https://epoch.ai/data/metr_time_horizons.csv)
  and archive member `metr_time_horizons_external.csv` use `Model` or
  `Model version`, `50% horizon minutes`, `50% horizon (minutes)` or
  `Time horizon`, and `Release date` (YYYY-MM-DD).

Credit for the horizon data goes to METR and Epoch AI, and for the archived
terminal scores to Terminal-Bench and Epoch AI ([CC-BY](https://epoch.ai/data)).
Archive URLs use `https://epoch.ai/data/benchmark_data.zip#<member>`.
Save the extracted CSV text. See the [illustrative copies](../tests/fixtures/market/benchmarks/).

The reader tries up to 32 copies on or before the report day, newest first
(16 MiB per copy). It flags malformed layouts and out-of-range scores and
tries the previous copy. An absent mapping or a valid table without the
exact version gives no value, without substituting an older or similar model.

## Solved-task basket

    aeon market refresh --saved quotes --date 2026-12-17
    aeon market basket --json

On the first refresh of each calendar month include both of these inputs in
the saved directory. The first valid review locks up to ten highest-usage
coding models (minimum eight) and their relative token counts for that month.

* Save the [OpenRouter monthly rankings](https://openrouter.ai/rankings?category=programming&view=month)
  table as rankings.html with model links and token counts. Alternatively
  supply rankings.json from the [OpenRouter rankings-daily API](https://openrouter.ai/docs/cookbook/administration/data-api)
  for the review period. Counts are summed by exact permaslug. OpenRouter
  rankings data is CC BY 4.0. Aeon normalizes the counts over eligible models.
  [OpenRouter terms](https://openrouter.ai/terms) prohibit automated page
  scraping and the API requires a key, so this input is manual.
* Supply coding.json keyed by exact OpenRouter coding model ID. Each value
  names the Verified submission directory in "submission" and measured mean
  raw tokens per attempted task in "tokens_per_task". The Verified resolved
  count alone cannot provide this number. Optional "permaslug" and "aider"
  identify the exact rankings and Aider versions. Keep unscored candidates
  in the map as empty objects so selection precedes score filtering.

Refresh saves raw inputs under data/YYYY-MM-DD and the review under
data/YYYY-MM.json in the market root. It downloads OpenRouter prices, the Aider polyglot YAML
and mapped SWE-bench Verified results. Override them with openrouter.json,
aider.yml and one SUBMISSION.json per submission. The latter two sources are
Apache-2.0 and MIT respectively. Replay the reduced example files offline with

    aeon market refresh --offline --saved tests/fixtures/market/basket --root target/basket-demo
    aeon market basket --json --root target/basket-demo

The examples use illustrative counts and prices and an excerpt of the Aider
polyglot leaderboard. Do not use the example mapping for live reports.

Each member's p_i is the daily OpenRouter USD rate for one million tokens
each way times tokens_per_task / 1,000,000 divided by resolved / 500.
A member without a score above zero or without a token measurement is left out
and listed under `dropped`. A price outside 0.1 to 10 times yesterday's is not
believed: the member stays at yesterday's price and is listed under
`held_price`. Without any valid price for a member there is no basket that day.
The weights of the members that stay sum to one. P_std is the sum of weight times p_i. The optional Aider
cross-check divides total_cost by test_cases times the second-pass success
fraction. The basket command reads the current snapshot offline and reports
an error when no basket was available. The export reads the matching date only.
