# Offline test book

The binary in this checkout is `aeon`. Run from the project root. Keep the
cache, answer keys, bank and run history out of the agent workspace. Use the
isolation precautions in [the bench guide](../README.md) for native grading.

## Privately written tasks

Keep real tasks, input JSONL, generated suites, results and the manifest
outside this repository and outside the agent's work folder. Never commit
them. Only add original work you have permission to use. The four tiny
examples below are invented to illustrate the format.

```sh
aeon bench book add --from FILE.jsonl --out PRIVATE-BOOK
aeon bench verify --suite own-arithmetic --book PRIVATE-BOOK
aeon bench run --mode benchmark --suite own-arithmetic --book PRIVATE-BOOK --root RESULTS --agent NAME --model MODEL --provider PROVIDER --trials 1
aeon bench book pilot RESULTS
aeon bench import RESULT-DIR --book PRIVATE-BOOK --root STATE
aeon bench book difficulty --root RESULTS --out PRIVATE-BOOK
```

`--out` is required for add. `--book` defaults to `bench/book` relative
to the working directory. Each add appends accepted rows to
`own-DOMAIN.json` and updates `MANIFEST.json`. A later public import
preserves these suites. A domain with multiple roles runs one batch per
role. Each batch has its own result directory. Import results before
adding more tasks to that batch, since import checks the suite hash.

Use UTF-8 JSONL, one object per line. Use a unique `id` (letters, digits,
hyphen or underscore), a `domain` slug (letters, digits and internal
hyphens), a `role`, the public `task`, and `size` of `large` or `xl`.
Give the author's `agent`, `model` and ISO date. A person can use a
pseudonym and model `human`. Explain the difficulty in one private
`why_hard` sentence. Supply at least three distinct, plausible mistakes
as `wrong`. Check their plausibility yourself. The importer can test
their structure and whether they fail, not what someone might attempt.

* **Coder** uses the usual bench language, snapshot, answer and array of
  hidden check lines. Optional `files` are editable modules. An
  `answer_files` map replaces named modules. A wrong answer can be a
  complete solution string or an object with `answer` and `answer_files`.
  For Python the import defaults to the id, or set `symbol`. Use
  `example` for a separate visible Rust, Python or shell test.

```json
{"id":"gap","domain":"arithmetic","role":"coder","language":"python","size":"large","author":{"agent":"Maker","model":"human","date":"2026-12-01"},"why_hard":"The order and sign can both change.","task":"Return the absolute distance between two integers.","snapshot":"from delta import distance\ndef gap(a,b): return distance(a,b)","files":{"delta.py":"def distance(a,b): return a-b"},"answer":"from delta import distance\ndef gap(a,b): return distance(a,b)","answer_files":{"delta.py":"def distance(a,b): return abs(a-b)"},"checks":["assert gap(-2,3)==5","assert gap(7,2)==5","assert gap(4,4)==0"],"example":"assert gap(1,2)==1","wrong":["def gap(a,b): return b-a","def gap(a,b): return abs(a)-abs(b)","def gap(a,b): return abs(a+b)"]}
```

* **Tester** supplies correct and defective Rust implementations. Each
  answer is a complete test file. The model sees the correct version.

```json
{"id":"odd","domain":"arithmetic","role":"tester","language":"rust","size":"xl","author":{"agent":"Maker","model":"human","date":"2026-12-01"},"why_hard":"A negative remainder can have the opposite sign.","task":"Test oddness for all signed integers.","correct":"pub fn odd(n:i32)->bool{n%2!=0}","defect":"pub fn odd(n:i32)->bool{n%2==1}","answer":"mod solution; #[test] fn signed(){assert!(solution::odd(-3));}","wrong":["mod solution; #[test] fn zero(){assert!(!solution::odd(0));}","mod solution; #[test] fn one(){assert!(solution::odd(1));}","mod solution; #[test] fn even(){assert!(!solution::odd(-2));}"]}
```

* **Reviewer** supplies a unified diff. The reference `defects` and each
  wrong answer are arrays of findings. Give the new path, one-based
  added line and a reviewer kind. The native grader tolerates three
  lines of drift, so a nearby line alone may still pass.

```json
{"id":"tail","domain":"collections","role":"reviewer","size":"large","author":{"agent":"Maker","model":"human","date":"2026-12-01"},"why_hard":"An empty slice is a valid input.","task":"Return the last byte or zero when empty.","diff":"--- a/lib.rs\n+++ b/lib.rs\n@@ -1 +1 @@\n-fn last(s:&[u8])->u8{0}\n+fn last(s:&[u8])->u8{s[s.len()-1]}","defects":[{"file":"lib.rs","line":1,"kind":"bounds"}],"wrong":[[],[{"file":"lib.rs","line":1,"kind":"logic"}],[{"file":"lib.rs","line":1,"kind":"tests"}]]}
```

* **Docs** (`ui-docs` also works) gives a filename, page and checklist.
  Findings use the checklist key and a one-based page line.

```json
{"id":"install","domain":"manual","role":"docs","size":"xl","author":{"agent":"Maker","model":"human","date":"2026-12-01"},"why_hard":"The client and server have different space requirements.","task":"Audit the installation notes.","file":"setup.md","page":"# Setup\nClient needs 3 GB.\nServer needs 8 GB.","checklist":["client: Client needs 4 GB.","server: Server needs 8 GB."],"defects":[{"file":"setup.md","line":2,"kind":"client"}],"wrong":[[],[{"file":"setup.md","line":3,"kind":"server"}],[{"file":"setup.md","line":2,"kind":"client"},{"file":"setup.md","line":3,"kind":"server"}]]}
```

**Review inputs before adding or verifying.** These commands execute
native code. Use the bench guide's isolation precautions on Windows and
Linux. Static checks screen for common network, clock, random input and
display APIs and for hidden material copied into public text. They cannot
prove arbitrary code safe or deterministic. Use only local toolchains.
The answer must pass three times, the unchanged workspace must fail,
and every wrong answer must fail the hidden grader. Add reports the line,
id and reason for each drop. It rejects duplicate ids and at least 90%
Dice overlap of distinct words in public task text and inputs, including
other suites in the book. The harness keeps answers, hidden checks,
wrong answers and difficulty notes out of the agent's folder and prompt.

Results include authors by task. For less familiar models give
`author.provider` and use `--provider` or provider/model names. A known
model family takes precedence over a router. If any author shares the
measured provider, the batch has `ranked: false` and the exclusion reason
`own family wrote these tasks` in `void`. It stays available for pilots.

Pilot reads a result folder or its immediate batch directories and prints
a report without changing any files. For each suite, a named model solves
a task with any judged pass across trials. `too_easy` means every pilot
model solved it. `review` means none did and a person should investigate.
Missing judgments are `incomplete`. Harness losses, partial runs and
invalidated evidence do not count. Use a separate results root per pilot.

## Pinned public tasks

Run `aeon bench book import --cache DIR --out PRIVATE-BOOK` with a private
output folder outside the checkout. Omitting `--out` uses `bench/book` in
the current working directory. Never check in generated suites or cache data.
The importer reads the following subdirectories when `FETCHED.json` is
absent. If present, the receipt selects sources and versions as usual.

* `natural-plan` contains `trip_planning.json`, `meeting_planning.json` and
  `calendar_scheduling.json`, each an object keyed by example id.
* `accessibility-fix` contains `tasks.jsonl`, one page repair per line.

These two exports have data pins and attribution in
`sources.json`. They have no separate licence files. The importer verifies
every selected file against its SHA-256 pin and records attribution and the
CC-BY-4.0 data licence in the manifest. Natural Plan's Apache-2.0 code is
unused. No upstream grader, model or network connection is needed.

The manifest gives read and kept counts by source and counts dropped for
each reason, including holdout and cell limits. A source snapshot date
records when the tasks were known to be public. The age tag
`public-by-2026-12-21` makes no claim about the original publication date.
Both exports always use the public split. The independent `origin` counts
separate public tasks from local pages, mutants and own work records.
`difficulty.json` reports attempts and passes separately for each origin.

### Orchestrator answers

The task text is `prompt_0shot`. Five-shot prompts and predictions are
discarded. The importer checks reference feasibility and keeps normalized
reference answers for offline verification. The runner omits these answers.
Use the following JSON formats in the answer file.

| Task | Example | Passing condition |
|---|---|---|
| Trip | `["Bay","Port","Vale"]` | Visit each city once for the specified length. Flight days count in both cities. Respect directed flights, total days and dated events. |
| Meetings | `[["Pat","09:30","10:00"],["Lee","10:15","11:00"]]` | Meet at least as many distinct friends as the reference, allowing time for travel from arrival and between meetings. Respect availability and minimum lengths. |
| Calendar | `["Monday","09:00","09:30"]` | Fit the duration, work hours, all busy periods and preferences. Choose the earliest slot when requested. |

The checker also accepts simple text with one dated stay or timed visit
per line. It grades the extracted schedule. Ambiguous or unparseable
answers fail. Small, medium and large map to S1, S2 and S3. Trip cutoffs
are 3–5, 6–8 and 9+ cities. Other cutoffs are 1–4, 5–7 and 8+ people.
The default plan draws up to 60 planning tasks per size.

### Page repairs

Return the complete HTML as a JSON string. The Rust checker handles image
alt text, input labels, button and link names, document language and title,
heading order, table headers and duplicate ids. It checks that the listed
faults exist in the original and that the reference repairs them. Missing
metadata, unknown faults and unverifiable repairs drop the item. In
particular, contrast, tab order, custom controls and focus styles require
checks outside this subset.

The checker accepts a conservative subset of static HTML. It preserves
element order, existing text, resources and styling, allowing changes such
as adding labels, correcting heading levels and converting cells to headers.
It rejects hidden content and changes to CSS. It does not render pages,
execute scripts or certify WCAG compliance.

### ClassEval and Exercism Python

These two catalogue rows stay unpinned until you review a snapshot.
Null version, licence digest and file digests are refused. Do not fetch from
this checkout. After a local copy exists, fill the pins from those files.

The importer reads the upstream files directly. It also accepts the same
rows as `items.jsonl` (one JSON object per line, ClassEval field names).
That converter is `src/book/classes.rs`: a ClassEval list or an Exercism
practice tree becomes the same row shape (`task_id`, `skeleton`, `test`,
`solution_code`, `import_statement`, `class_name`, `test_classes`,
`methods_info`, plus `task` for Exercism instructions).

**ClassEval** (MIT, https://github.com/FudanSELab/ClassEval): pin `LICENSE`
and `ClassEval_data.json` from the repository root. That JSON file is a
list of objects with `task_id`, `skeleton`, `test`, `solution_code`,
`import_statement`, `class_name`, `test_classes` and `methods_info`.
`import_statement` may be a list of lines or a string. These shapes come from the
public descriptions and invented fixtures, not from a snapshot: check the first
import's `dropped` counts.

**Exercism Python track** (MIT, https://github.com/exercism/python): pin
`LICENSE` and either a converted `items.jsonl` or each practice exercise
you want. For exercise `NAME` (module `name` with hyphens turned
to underscores) the public files are:

* `exercises/practice/NAME/.docs/instructions.md`
* `exercises/practice/NAME/.meta/config.json`
* `exercises/practice/NAME/.meta/example.py`
* `exercises/practice/NAME/name.py`
* `exercises/practice/NAME/name_test.py`

Concept exercises, student submissions and extra track tooling are out of
scope. Hidden `.docs` and `.meta` segments are allowed only as those exact
directory names in a pin path.

Each kept item is public, tagged with source, MIT and the source
`contaminated_before` date (or a per-row `item_date` when the export has
one), and counted in `origin.public` separately from own tasks. Item text
and answers stay in the private `--out` folder, never in this repository.
The source report counts the kept items in `sizes.small`, `sizes.medium` and `sizes.large`
from the reference answer (method count and non-comment lines) together
with the book's task-scope rule (`suite` on a single solution file). Size
is not raised to chase a quota.

Grading uses the existing Python grader, offline, with its 30 s limit and
`python -E -s -S -B`. The source unittest module is inlined as `checks`
after rewriting `from ClassName import` / `from name import` to
`from solution import`. An item is dropped, with that reason, when the
skeleton, reference, tests or import need a module outside this stdlib
allowlist, the network, a clock (`time`, `datetime.now` / `today`),
random input (`random`, `secrets`, `input(`) or a display (tkinter,
matplotlib, and similar). It is kept only when the reference passes three
times and the empty skeleton fails those tests. Suites from a private
import run with `aeon bench verify --suite` on Windows and Linux.

## Other sources and fetching

**The rest of the catalogue is not a download lock yet.** It has
project links, verdicts and a few releases, but no immutable
file URLs, reviewed licence digests or data digests. Null pins deliberately
block fetching. No source data or third-party licence text ships here.
The importer accepts JSONL exports. It cannot unpack arbitrary upstream
datasets, Parquet tables, source trees or archives. Prepare reviewed exports
and fill the pins before using these commands.

```sh
node tools/book-fetch swe-live
aeon bench book import --cache book-cache --out bench/book --plan bench/book/plan.json
aeon bench verify --suite book-reviewer-audit-s1
aeon bench run --mode benchmark --suite book-reviewer-audit-s1 --agent fixture --model local --trials 1 -- ADAPTER
aeon bench import RESULT-DIR --root results
aeon bench book difficulty --root results --work-db work.db
```

Run the first command yourself, never through an agent. Pass all wanted ids together.
It replaces the selection in `book-cache/FETCHED.json` after validating
every file. Redirects, unlisted hosts, credentials, query strings and
non-HTTPS downloads are refused. Use a private, empty cache directory.
The importer reads the selection and verifies each digest again against
`sources.json`. A failed fetch can leave partial cache files. Rerun the
complete selection after an error. Do not publish the cache or its holdout.

### Adding a source

1. Check `rejected.json`. Record an id, provenance URL, immutable version,
   roles, allowed types, date field, contamination date, scope rule and
   role-to-check mapping.
   Decide yourself whether you may use Multi-SWE. Aider exercises must come through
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

`plan.json` gives the counts. Keys are role/type/scope. Omitted
cells draw zero. SHA-256 ordering reserves floor(n/5) in each cell before
ranking eligible failures by Elo and filling remaining slots. Only the
reserved ids go to `book-cache/heldout.json`. Fresh items are
post-cutoff Live items, generated items and reversals of newer fixes.
Older items can compare agents with similar exposure. They cannot establish
uncontaminated capability. Manifest counts separate splits and flag counts
below 31 and below 40. A thin cell never fails import.

* Coder feature S4, reviewer audit S4 and tester tests S4 are borderline.
  Tester S4 targets only 31. Coder harden S2 and S3 depend on Java grading.
* Coder perf, plugin, tooling, conform S3 and above and S5 need own tasks.
  DevBench has only 22 repositories. Reviewer S5 has no verified source.
* Docs S1 through S3 include generated violations and eligible page repairs. Docs S4 has no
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
