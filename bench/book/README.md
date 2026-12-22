# Offline test book

The binary in this checkout is `aeon`. Run from the project root. Keep the
cache, answer keys, bank and run history out of the agent workspace. Use the
isolation precautions in [the bench guide](../README.md) for native grading.

## Source status and owner fetch

**The catalogue is not a download lock yet.** The source guide supplied
project links, verdicts and a few releases. It did not supply immutable
file URLs, reviewed licence digests or data digests. Null pins deliberately
block fetching. No source data or third-party licence text ships here.
The importer accepts JSONL exports. It cannot unpack arbitrary upstream
datasets, Parquet tables, source trees or archives. Prepare reviewed exports
and fill the pins before using these commands.

```sh
node tools/book-fetch swe-live
aeon bench book import --cache book-cache --out bench/book --plan bench/book/plan.json
aeon bench verify --suite book-reviewer-audit-s1
aeon bench run --suite book-reviewer-audit-s1 --agent fixture --model local --trials 1 -- ADAPTER
aeon bench import RESULT-DIR --root results
aeon bench book difficulty --root results --work-db work.db
```

Only the owner runs the first command. Pass all wanted ids together.
It replaces the selection in `book-cache/FETCHED.json` after validating
every file. Redirects, unlisted hosts, credentials, query strings and
non-HTTPS downloads are refused. Use a private, empty cache directory.
The importer reads the selection and verifies each digest again against
`sources.json`. A failed fetch can leave partial cache files. Rerun the
complete selection after an error. Do not publish the cache or its holdout.

### Adding a source

1. Check `rejected.json`. Record an id, provenance URL, immutable version,
   roles, allowed types, date field, contamination date, scope rule and
   role-to-check mapping. Use only the stages approved in the source guide.
   Multi-SWE needs the owner's IP decision. Aider exercises must come through
   Exercism repositories. Exclude student work, site content and design or
   comment generation. Use sanitized MBPP and prefer EvalPlus tests.
2. Review the actual licence text. Set `spdx`, `licence` and
   `licence_sha256`. Put lowercase SHA-256 digests for `items.jsonl` and
   every additional file in `files`. Set `urls` to a map from every relative
   file name, including the source licence, to its reviewed download URL.
   Only add a host after reviewing its ownership. Pins must be obtained
   independently of the download being checked.
3. For bundles set `bundled` true. Add each repository licence to the file
   and URL maps. Set `upstream[lowercase_repo][base_commit]` to an object
   like `{"licence":"copies/example.txt","spdx":"MIT"}`. The digest binds
   the reviewer's SPDX decision to the text. The gate checks explicit SPDX
   declarations and prohibited terms, and relies on that review for unmarked
   text. Missing mappings and disallowed upstream licences drop individual
   rows. A missing pinned fetch file or bad source licence stops the import.
   The manifest lists accepted licence copies under `licences/<id>/`.
4. Add small synthetic inputs and mismatch tests. Use
   `cargo test --locked --offline book` and `node tests/fixtures/book/fetch.cjs`.
   The latter injects file bytes in place of the download function.

### Cache rows

Each line is an object with `id`, `task`, `language` and the configured ISO
date field. Bundles also require `repo` and `base_commit`. Use `project` for
Defects4J. SWE exports can use `instance_id`, `problem_statement`,
`created_at` and string-encoded test lists. Provide the relevant inputs below.

| Purpose | Fields |
|---|---|
| Scope | Unified `patch` with a/ and b/ paths, or `files` or `file`. Flags include new_package, multi_repo, new_repo, oracle, suite, wsl, network, hardware, credentials, terms, area, open, report, regression, benchmark, human and two_platforms. |
| Prior evidence | `human_time` in minutes or original bucket and `source_label`. SWE Verified difficulty is a time bucket. Other difficulty labels stay separate. |
| Coder and tester | Rust snapshot, answer and nonempty checks, or correct, defect and reference test answer. For repository tasks supply patch, FAIL_TO_PASS and PASS_TO_PASS. External command arrays are data only. |
| Reviewer | Forward fix in patch, optional cwe or bounds/error_handling kind. Reversal gives planted lines and the original is a clean control. Juliet needs case and a behavioural flag for tester eligibility. |
| Research | Issue, context and patch with named hunk headers and flipped tests, or context and gold for CRUXEval and RepoQA. Localisation answers use file:, function: and test: prefixes. |
| Docs | A base page and file, or required names for the CodeSearchNet checklist. The generator chooses one of eight violations per base id and seed. |

Use the same seed for repeated measurements. Review generated mutants for
behavioural equivalence and review hunk labels before interpreting results.
Native Rust and finding graders use the existing harness. Unsupported tests
are reported as `ungradable-here` and skipped by runs. RepoQA uses a reduced
token multiset Dice score above 0.8, not the upstream tree-sitter metric.
CodeSearchNet checks a submitted list of names only. No prose quality claim
or judge score is available.

## Sampling and limits

`plan.json` gives the section 6 counts. Keys are role/type/scope. Omitted
cells draw zero. SHA-256 ordering reserves floor(n/5) in each cell before
ranking eligible failures by Elo and filling remaining slots. Only the
reserved ids go to `book-cache/heldout.json`. The guide narrows freshness to
post-cutoff Live items, generated items and reversals of newer fixes.
Older items can compare agents with similar exposure. They cannot establish
uncontaminated capability. Manifest counts separate splits and flag counts
below 31 and below 40. A thin cell never fails import.

* Coder feature S4, reviewer audit S4 and tester tests S4 are borderline.
  Tester S4 targets only 31. Coder harden S2 and S3 depend on Java grading.
* Coder perf, plugin, tooling, conform S3 and above and S5 need own tasks.
  DevBench has only 22 repositories. Reviewer S5 has no verified source.
* Docs S1 through S3 depend on generated violations. Docs S4 has no
  cleared source. Research targets S1 through S3 only.
* The conform S1 pool is saturated. Treat it as a floor. Repeated trials,
  paired controls and related tasks need care when interpreting intervals.

## Difficulty and failure history

Use a result folder, a root of batch folders, or the root passed to bench
import. Book imports retain tagged attempts under the state's `book` key.
The optional read-only work database uses `work_record` run-end records.
Supply failure_class and owner in extra, and brief, tests, files and scope
inputs in extra or params. The reader cannot recover absent briefs or tests.
It skips unclassified own failures. Keep these files private.

`difficulty.json` contains item estimates and unit abilities. `failed.json`
retains failed items and their attempts across imports. Back it up. A future
draw prioritises bank ids still present in the approved pool. Own records
need a licensed, runnable export to enter suites. Fits exclude held,
harness, provider and brief outcomes. Run ids deduplicate repeated imports.
Counts of 30 or less carry `no claim`.

Rasch and 2PL use damped penalised Fisher scoring with unit normal priors
and conditional diagonal standard errors. Elo uses the Rasch logit scaled
to 400 points per factor of ten, centred at 1500. Rates use Wilson intervals.
The horizon fits success against log minutes when both outcomes occur and
the slope is negative. Time buckets are never silently converted to minutes.
Disagreement flags require a Wilson interval excluding 50% in the opposite
direction to an extreme prior or numeric human time.

Usage comes from adapter usage.json or available CLI events. Claude thinking
is included in output. Missing counts stay null. The unit is agent, model
and effort. Ratios use its median and z-scores use log(1 + tokens).
Overflow counts as failure and takes the highest observed spend in the
unit for normalisation. Means have approximate normal intervals. High spend
means above 1.5 times baseline with all passes. Traps average below 0.75
with at least half failing. Pearson correlations use items with over 30
observed spends. These indicators are exploratory.
