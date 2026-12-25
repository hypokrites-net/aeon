# Changelog

What changes for a user, the newest version first.

## Unreleased

If you come from 1.0.0a, read the part on 1.1.0a below as well.

- A version has four numbers now, MAJOR.MINOR.SUB.REVISION, and a letter for an alpha. An odd SUB, as in 1.1.1.52a, is a
  build in development and an even one a release; REVISION counts the builds.
- The tasks under a provider are sorted by task number now, and `s` also sorts them by time worked, tokens, state and
  title. Chats and work without a task number always stand above the numbered tasks.
- The panels of `aeon top --look` no longer move by themselves: a longer list or text in one leaves the size of the
  others as it is. Only you move a border, with the mouse.

In short:

- `aeon top` goes on in the background when its window closes, and the next
  `aeon top` shows it again with its graphs and histories. `q`, F10, Ctrl-C and
  `aeon top --quit` end it; `b` leaves it in the background at once.
- `aeon run --background` runs a task without a window, `aeon log --follow RUN-ID` and the details in `aeon top` show what it prints, and `aeon serve` keeps the live view ready without one; see [Runs without a window](docs/manual/runs.md#runs-without-a-window).
- `aeon service install` lets systemd, OpenRC or Windows start `aeon serve`, always as you and never with rights of the system; see [Aeon as a service](docs/manual/service.md).
- `aeon top --look` shows the live view as five panels, with the mouse, and in
  the colours you choose.
- `aeon pause 50m` holds all runs of Aeon on this computer, and `aeon resume`
  lets them go on.
- Every record names the computer it was made on, and whether a run counts is
  decided by a person or an orchestrator who signs for it.
- `aeon setup` looks at what is there and asks for the rest, one question at a
  time, and one file in your home folder, `.aeonrc`, holds your settings.
- `aeon machine` says how well this computer suits the work of agents.
- The ledger says which tool, under which account, did each run, and `aeon report
  usage` who used how much of an account that several share. It names nobody's
  address.
- Days are UTC days everywhere, and several figures are counted anew. See
  "Changed".
- The details of a job, which Enter opens, say how long it worked, how long
  it rested and how much CPU time it used, beside its real time: an agent
  that rests between turns, is paused or frozen no longer looks as if it had
  worked all the time its row shows.
- `aeon hibernate RUN-ID` ends the processes of a task whose tool can go on
  with its session, so that its memory comes free, and `aeon wake RUN-ID` lets
  it go on where it was, also after a restart of the computer. Off until
  tested, like freeze; see
  [Hibernate and wake](docs/manual/runs.md#hibernate-and-wake).

### Changed

- **The ledger panel names no tasks.** They stand in the details of a writer,
  which Enter opens.
- **The times of a job have names.** The one time on a job's row is its real
  time, the clock time since it started, which goes on while the agent rests.
  The row keeps it, and the details that Enter opens now name four: `Real
  time 1h25m  CPU time 12m  worked 47m  rested 38m`, with `-` for what nothing
  tells. A conversation in the Grok Bot app says `changed 59s ago` instead:
  that was the time since its last change, shown as if it were its age. See
  [the times of a job](docs/manual/screen.md#the-times-of-a-job). `aeon runs
  --json` and `aeon watch --json` add `paused_ms` and `running_ms` beside
  `elapsed_ms`, the end of a run in its `ledger.jsonl` adds `active_s` beside
  `wall_s`, and `aeon report agent` gives `active_s` for each run. No key that
  was there changed.
- **The day of a report is the UTC day,** as in the live view. It was the day of
  the US Pacific coast, seven or eight hours behind, so the figures of a single
  day or week differ from those in older reports. Only `aeon export --brief`
  keeps the Pacific day. `aeon report hourly --day 2026-12-15` now names the
  15th on its cover; it named the 16th.
- **The first line of `aeon top`** has the date, as in
  `24 DEC 26  07:50:12 UTC`, instead of `today PT`, and counts that UTC day.
- **`failed` in the live view** has one meaning in the first line, its window and
  the list of events: it was decided so, or the run ended with an error and nobody
  has decided anything yet. The first line left out those of the second kind when
  only `records/` had them, so the count of a day gone by can be higher than it
  was; a run that landed no longer counts as failed as well. The list of events
  called every run failed whose work was rejected or that was lost; it now says
  `rejected` and `lost`, and a run that ended well and changed nothing is
  `finished`. The figures of `aeon report` are the same as before.
- **The processes in the details are a table** in both views, one row each with every figure under the name of its column, the sum first and the idle ones that are alike as one row that Space opens; a list longer than its place says which rows show, as in `rows 1-20 of 41 · J K scroll · Esc closes` at the top of its frame, and in `aeon top` a desktop app's row has its figures under CPU, RSS and PROCS. See [the panels](docs/manual/screen.md#panels).
- **Costs:** every report counts a run's cost once, with its corrections, at the
  time it ended. Money paid in no longer hides what was used of a balance.
- **A reading that repeats the last one** is no new record. The time it was read is
  kept and shown all the same. `aeon record probe` then answers with
  `"recorded":false`.
- **Costs that are not known** are `null` in `aeon profile`, no longer $0, and
  the routing advice ranks such a configuration after those with a known cost.
  Claude's own work has no assumed $200 plan any more: without a plan in
  `config/plans.md` and without a market price its cost is unknown.
- **Whose commit it is:** a commit without a `Coded-By:` line belongs to the
  agent that `git.authors` in `history.json` gives for its author's address,
  else to nobody. It is no longer Claude's by itself. List your own addresses
  there to keep the old figures; the hourly report shows the rest as `untagged`.
- **Archived runs count** in profiles, `aeon prompt ab`, the prompt level,
  strikes, identities, hosts and the history as they did before they were
  packed. Numbers of runs, rates and tiers can change.
- **Names of agents:** the ledger gives an agent one name, however a record
  writes it, so `DeepSeek` and `DeepSeek-OR` are no longer two.
- **Agents you no longer use:** Aeon has no fixed list of them.
  `aeon agents set NAME --retired yes` leaves one out of pace, quota and profile.
- **A strike by a program never takes effect by itself,** whatever its evidence.
  It waits for the one who may decide.
- **A wrong command line ends with exit code 2,** for every command, says what is
  wrong and shows the help of that command alone. Many commands ended with 1.
  `aeon ledger audit` and `nightly` say it on stderr, no longer on stdout.
- **Dispatch requests** no longer name a user, since anyone could write any name
  there. An `aeon-dispatch` node of an older version refuses the new requests:
  start it anew after the update.
- `aeon market basket` lists a member kept at yesterday's price under
  `held_price`; `dropped` names only those left out.
- The profile has no `bench` and no `swebench_verified` any more: nothing filled
  or used them. The gains of the prompt level are fixed, so gains set by hand in
  `tuning-state.json` have no effect.

### New

**The live view**

- **Admin mode.** `F12 Admin` on the last line has the system ask you for
  its rights, with the prompt of Windows or with sudo. A yes starts a small
  helper that has them and only reads; Aeon itself stays a normal program. The
  first line then says `ADMIN`, and the live view shows what only those rights
  show: events at once, and on Windows the bytes that each agent and each task
  sends and receives, and those that reached a disk. F12 again ends the
  helper; a no changes nothing and one line says so. The helper sends numbers
  only, takes no input, writes no file, starts no program and ends with Aeon.
  F12 asks only where Aeon is installed so that administrators alone can
  change it, and otherwise says how to install it so; `aeon install` does not
  do that yet. An Aeon started as administrator or with sudo has the mode on
  from the start, and F12 stops and starts the readings there. See
  [admin mode](docs/manual/screen.md#admin-mode).
- **An Aeon with administrator rights keeps them to itself.** It starts no
  other program (no agent's tool, no git, no run) and answers no dispatch
  request; the figures that need a tool stay as last read and say so. `aeon
  run` and the other commands that start a program refuse then, unless
  `--with-rights` stands on that command line. On Linux under `sudo -E` it
  writes the ledger as the folder's owner, so no file there belongs to root.
- `aeon top --look` shows five panels on the figures of `aeon top`, which stays
  the default: the computer with its grade and graphs, the providers with a bar
  each, the agents with their tasks, the events, and the ledger with who writes
  to it from which host. `1` to `5` show and hide a panel, its lit letter
  selects it, `s` changes its sorting, and Enter or a click opens the
  details. Borders can be dragged, and the next start looks the same. `t`
  chooses the colours: btop, dark, light, high contrast and the 41 themes that
  come with btop.
- The classic view and the panels have the same menus, keys and list of keys: on
  the agents Left and Right fold, `s` goes through four orders and `r` reverses.
- A click on `landed`, `failed`, `lost` or `left out` in the first line opens a
  window with exactly those runs; the letters `n`, `i`, `t` and `l` do the same.
  `1`, `7` and `0` choose today, seven days or all, and `f` strikes or restores.
- The windows, the events, the line of a run that finished and its details say
  what the run was and who reviewed it, when that was told. When no run of a
  window has a name, its column gives its room to the rest, and one dimmed word,
  `unrecorded`, stands where nothing more is known of a run.
- `d` opens a page on the ledger, with who signed how many records.
- Keys answer at once also with very many records. With 100,000 of them a key
  took up to a second and a half.
- Counts and sizes are written in one way everywhere: tokens are `950`, `17.2k`
  or `3.1M`.
- Every provider's balance says how old it is once it is older than 20 minutes.
- `=` does what `+` does, and Page Up, Page Down, Home and End scroll the help.

**Settings**

- `aeon setup` first looks and changes nothing, then asks in plain words for what
  is missing: the folder of the ledger, a copy of the program on your path, your
  key and its recovery file, the screen, a note of the ledger elsewhere, names
  for your accounts. It does so in windows with the mouse where the terminal has
  room for them, else in lines. Enter takes what it recommends, a step can be
  skipped, and each is done when it is answered. `aeon setup --check` only looks,
  and ends with 4 when something is missing or wrong.
- F4, then F9, opens the settings as windows in the live view. The colours, the
  delay and the panels change at once.
- A window over the panels closes by a click beside it, that of a run's record
  too, and asks first when something you typed would be lost.
- `aeon install` copies the program into your own folder of programs. It changes
  no path and replaces no other program unasked.
- `.aeonrc` in your home folder holds the settings of your account as
  `name = value` lines with a comment above each: the folder of the ledger, what
  the screen opens with, whose key signs, how much is logged, which providers
  show. An argument goes before a variable, a variable before the file. Every
  command and every program that Aeon starts then records in the folder that the
  file names; when `AEON_HISTORY_DIR` names another one, each command says so.
  Without the file everything is as before.
- `aeon config list` shows every setting with its value and where that comes
  from; `get`, `set` and `unset` read and change one and keep your comments.
- A line that Aeon does not understand is named with its number and the nearest
  name that there is, and no command is carried out until it is mended, so that
  nothing is recorded in a wrong place. The screen opens all the same.
- `aeon top --classic` shows the classic view where the settings say panels.

**Runs**

- `aeon pause 50m`, or F9, pauses all runs of Aeon on this computer, or those of
  one agent or task, or one run. They go on by themselves; `aeon resume` ends
  the pause early. New runs wait. Builds of other sessions are paused only when
  you say yes to each.
- `aeon signal RUN TERM` ends what is left of a run whose `aeon run` is gone, as
  `aeon stop` does.

- `aeon run --title TEXT` and `aeon event ... --title TEXT` give a run a name.
- `aeon event change.merged` takes `--reviewer NAME`, which is only text and gives
  nobody a right, and `--at TIME` for a landing you report later; the record
  keeps both times.

**Your plan**

- An agent's pace can count to another time than its reset, for a week that ends
  early: `aeon target Claude 100 --by "2026-12-24 23:00" --why TEXT`. From
  another computer the same comes as a signed message, made with `aeon sign` and
  carried out once with `aeon apply`.
- Claude's share of its plan can come by itself: `aeon record statusline` takes
  what Claude Code gives to a status line, and `mods/aeon-usage` does the same
  from the desktop app. Neither asks Anthropic, and you add either one yourself
  ([Claude's own figures](docs/manual/usage.md#claudes-own-figures)).
- `aeon tools` lists the agent tools of this computer: for which account of the
  system, signed in to which account at the provider, and since when. You give an
  account a nickname with `aeon tools name codex plus-main`. The ledger gets a
  record when something about a tool changes, and every run, reading and target
  says which accounts it was made under. Accounts are marks and nicknames
  there: no address, name, ID or key is kept, and Aeon opens no file with sign-in
  data. For this `aeon scan` and the live view ask Claude Code and Codex whether
  they are signed in ([Whose account](docs/manual/usage.md#whose-account-aeon-tools)).
- `aeon report usage` splits what an account lost since its last reset among the
  people, orchestrators and system accounts whose runs used it. What is left is
  `outside Aeon`, and a split by minutes is called an estimate.

**This computer, and others**

- `aeon machine` grades how well this computer suits the work of agents, from F
  to AAA, says what holds the work up and what would help. `aeon top` takes the
  readings while it runs, `aeon machine record` without it. They stay on this
  computer for 90 days and name no program, file or site. `aeon machine off`
  ends it.
- Every record names the computer it was made on. `aeon host` shows what each is
  made of, and names or brings in others. Serial numbers, addresses and the
  names of computers and users are never kept. `--host ID` and `--by-host` part
  ratings, profiles and reports.

**Who decides, and the ledger**

- Whether a run counts is decided by the person it was done for or by the
  orchestrator that made it, never by the worker: `aeon validate`,
  `aeon invalidate` and `aeon dispute`. `aeon run --orchestrator NAME --for PERSON`
  says whose task it is, and every figure that leaves runs out says who decided.
- `aeon identity` makes and keeps the keys for that. They stay outside of
  Aeon's own process: in the security chip of the computer (TPM) where one works,
  in a software key, or in your own SSH key. Before a key signs, Aeon names it
  and shows all that it signs. The chip has only been tried with made-up ones so
  far.
- A person's software key has a passphrase on every system. Builds since 1.0.0a
  let Windows ask for it, with a prompt that Microsoft removes in April 2027;
  a key made that way can't be opened after that. `aeon doctor` and
  `aeon identity list` name such keys. Before April 2027 run
  `aeon identity rotate NAME`: the new key is in the chip where one works, else
  it has a passphrase. What the old key signed stays good.
- On Windows a new key with a passphrase is encrypted for the account as well, so
  that a copy of its file is worth nothing elsewhere. Keys made before go on as
  they are. When the account is gone the key is too: make a recovery key, which
  opens on any computer. `aeon identity recover` works there also when Aeon's
  folder came along with keys that no longer open; the ledger refused it.
- `aeon identity lookup FINGERPRINT` says whose key it is, and
  `aeon identity keyring attach FILE` lets it look in your own file of public
  keys too.
- `aeon identity lookup FINGERPRINT --online` also asks pages of SSH keys and PGP
  key servers, only those you set with `aeon identity source add NAME URL`, and
  only when you say `--online`. A key that is found gets a name marked `not
  checked` and no right.
- Windows and WSL may write to one folder at once. Two records with one number
  are a fork that `aeon ledger verify` names, not a broken chain.
- Lines that an older Aeon wrote are no alarm once a later record has sealed them,
  nor in their first minute. `aeon ledger verify` tells the sealed ones in one line,
  with how many, in how many files and since when, and warns of a new one with its
  file, line and reason. So does the live view, which tells the sealed ones only
  with the ledger.

**Benchmarks**

- The sets for testers, for UI and docs, and for reviewers have 100 tasks each;
  they had 20, 20 and 24. Results of the new versions are not compared with
  those of the old ones.
- `aeon bench book add` takes tasks you wrote yourself, and `aeon bench book pilot`
  finds those that every model or none solved. `aeon bench run` takes one trial
  on every suite, and `--answer-limit`.
- The settings of a model for aider can lie in the state folder's `config/` as
  `aider-NAME.model.settings.yml`.

**The commands**

- `aeon help`, `aeon help COMMAND` and `aeon COMMAND --help` print the help and
  end with 0. The options of a command may stand in any order.
- The reference is now a [manual](docs/manual/README.md); the README has the
  installation, the first steps and the everyday commands.
- `aeon chat PROVIDER` holds one lasting conversation with a provider through
  its own tool and your sign-in there, with a model and an effort you choose,
  without tools for files, commands or the network, and keeps no text of it;
  for now with Claude, and `aeon chat --list` says why not with the others. See
  [Chat](docs/manual/chat.md).

### Fixed

**Records and figures**

- A ledger of more than 256 MiB, or with a line that is not text, is read. A
  ledger file that cannot be read stops a command, which says so. Strikes and
  results in it were silently passed over.
- A power cut while Aeon writes a file no longer leaves half of it, and a file
  that another program has open under Windows is tried for 5 seconds. Two
  programs that change the list of agents or the tuning state at once wait for
  each other.
- The time a run took counts under both names it has in the ledger, in the report
  of an agent and in the totals of what was struck as well.
- `aeon history` counts the same lines from every folder it is started in, and
  also where the main branch is not `main`.
- A line that somebody puts into a sealed file, or writes on, shows at once in the
  live view and to the next record; it was taken for one that was added. An old line
  that only one of two systems had sealed, as both wrote at once, no longer breaks
  the chain, nor does one that was packed by `aeon ledger archive` before a record
  sealed it: the archive now has it sealed first.
- `aeon ledger nightly` keeps one copy of the database, not one for each day, and
  a landing left for the next night is not reported as unresolved.
- The result of a run is found also when the program printed something that is
  not text, or very much. `aeon run --summary` reads logs of any length.

**Runs**

- One very long log, or a folder that cannot be read, no longer makes
  `aeon runs`, `watch`, `stop` and `signal` fail for all other runs.
- Under Windows, closing the window of `aeon run` stops the command and writes
  the end of the run, which counted as lost. A long run no longer ends a
  stranger's process that got the number of one of its own.
- Under Windows `aeon watch` no longer takes a write into the run's own folder
  for one outside of it when capitals differ.
- A run cannot decide as the owner about strikes, identities and hosts by taking
  a variable away.
- The search tool that Claude keeps open beside a session is no longer listed as
  an agent.

**The live view**

- A figure that changes no longer makes its whole row blink. Only the characters
  that differ from what the terminal shows are written, a row is no longer
  emptied before it is written, and a frame is sent with one write. When a row
  has an emoji or another character that terminals give different widths and
  something from that character on changes, the row is written from there to its
  end. After another size, or when another program had the terminal, the whole
  screen is written again without being cleared first.
- Under Windows it reads all processes with one call, and also shows an agent
  whose process it may not open, without its command line.
- After an error in the background it goes on filling `records.db` and checking
  the chain.
- The details of a job show its provider's balance and pace, which were `n/a` for
  every job. Sorting by context, which sorted nothing, is gone.
- A second command such as `aeon freeze` no longer takes the running agents out of
  the table for a moment.
- It says when the events of Windows stopped by themselves, and asks for
  administrator rights only when they are what is missing.
- The form of a strike shows the whole command, and Enter says why nothing was
  struck.
- It no longer says `Feedback saved` when nothing was, or only a flag. An account
  without the key of a person is told so, and how it gets one. A choice of
  colours, panels or times that could not be kept for the next start is said, too.
- F9 says what it did. Before it pauses, it says how many of the agents it can
  hold (`2 of 10 agents`), which are the ones started with `aeon run`, and asks
  in a window whose first choice is No; where it can hold none, it asks whether
  to hold new runs only. The answer is one sentence that fits the line, such as
  `Nothing paused: these 8 agents were not started by Aeon. New runs are held.`,
  and Enter opens the agents in a window, one a line, each with what can be done
  about it where it runs. It was one line with every session strung together.
- A pause shows while it is on: the first line of both views says `PAUSED` with
  the time left, or `PAUSED until you resume`, also when the pause holds no run,
  and F9 reads Resume. The panels showed nothing of it. A pause without an end
  that holds no run stayed on unseen and held every new run; the live view now
  asks about it when it starts.
- An `aeon run` that waits for a pause says which pause holds it, since when,
  and that `aeon resume` lifts it. See [pause and
  resume](docs/manual/runs.md#pause-and-resume).

**Benchmarks and prompts**

- `aeon bench book` and `--book` work from the command line, which refused them.
- Ctrl+C, a time limit or an ended benchmark also ends the programs that the
  checks started.
- A right answer is no longer refused because a function's name ends in `main`,
  nor a pass stopped for a harmless command such as `cmd /c npm start x`.
- Under Windows, Git Bash is found wherever Git is installed.
- The prompts for smaller models keep every sentence of the brief, and take in
  only files inside the repository, also through links.
- A refused approval of `aeon tune` says why, and a token holds although the quota
  moves meanwhile.

**Everything else**

- `aeon ... | head` no longer ends in a crash report, for `aeon pause` and
  `aeon resume` too.
- A `git`, `ssh-keygen` or agent program that hangs is ended after a limit, and
  no longer holds a command for ever.
- `aeon doctor` names the keys that have to be moved also when the security chip
  does not answer. It showed only the error.
- `aeon scan` starts no program from the current folder or from a relative folder
  in PATH.
- `aeon ledger build` refuses words it does not know, which it ignored.
- A version built inside another project's repository no longer names a commit of
  that project.

## 1.1.0a (2026-12-23, alpha)

In short:

- The ledger is a chain. Every record has a number and the hash of the one before it,
  so a change, a gap or a missing record is found: `aeon ledger verify`.
- A note of the chain's end can stand on another disk or machine, so that a cut-off end
  is found too: `aeon ledger anchor`.
- `aeon top` has menus on the function keys. The Actions menu (F3) is there but off
  until it has been tested.
- Keys answer at once, however long a reading takes. The first line shows processor and
  memory use and how often the figures are read; `-` and `+` change that.
- Every provider counts down to the next reading of its account. `<` and `>` set the
  minutes, F5 reads all of them now.
- A finished run says how long ago it ended, and leaves after five minutes. Nothing is
  listed under "Unknown" any more.

Not in it: signed records. Those are planned for 1.5.

### Changes

- `aeon top` shows for every provider how long it is until its account figures (balance, pace, reset) are read again, as `27:42`, or `reading`, `failed 12:05`, or `by hand 12m` where Aeon can't ask by itself (Claude, OpenRouter). `<` and `>` change that time for the selected provider by a minute, from 1 to 90 (30 at first), and it is kept; F5, Reload, reads all of them now. Each provider has a schedule of its own; until now one scan every ten minutes asked all of them.
- An agent that Aeon only saw running, such as Codex-Sol, no longer counts as one of OpenRouter's in pace, balance and cost: the host it was recorded with decides, not the client Aeon would start it with.
- `aeon top` has one line for OpenRouter. An agent it serves, such as DeepSeek-OR, got a second line with the same balance where the records did not say through whom it ran.
- Keys and menus in `aeon top` no longer wait while figures are read: reading has threads of its own, and a key shows its effect within a few milliseconds, however long a reading takes. A new reading leaves the selected row, the folds, an open menu, a typed search and the scroll place as they are. What a halt or a strike did shows on its row at once.
- The first line of `aeon top` shows the computer's processor and memory use and how often the figures are read, as `CPU 82%  MEM 57%  - 2000ms +`. `+` and `-`, or a click on them, change that in steps of 100 ms from 100 to 10000 ms, `aeon top --refresh 500ms` sets it at the start, and the last choice is kept.
- `aeon top` uses about a third of the processor time it did: files and commands that did not change are not read again, and `git diff` runs at most every 10 seconds per repository.

- Off until they have been tested: the Actions line on F3 and `aeon freeze`, `resume`, `halt`, `priority` and `slow`, all described below. F3 stands dimmed in the bar; it, F6 to F9 and the commands only say so (the commands exit 2). `AEON_UNTESTED_ACTIONS=1` turns them on for a trial. Strike stays on `f`.
- `aeon top` has menus. The last line reads F1 Help, F2 Search, F3 Actions, F4 View, F10 Quit. F3 opens a second line over it, in grey, for the selected row: F6 Freeze, F7 Halt, F8 Strike, F9 Priority, F10 Slow. F4 opens one for the table: F6 Sort by CPU (a switch), F7 Collapse, F8 Expand tree; it stays open for the next choice. Both go by key, Left/Right and Enter, or mouse. What can't be used on a row is dimmed and says why. Search moved from F3 to F2, Strike from F7 to F3 F8, Stop from F9 to F3 F7, Sort from F6 and Collapse from F5 to the View menu; the letters `f`, `s`, `p` and `x` are as before. Narrow screens shorten the words before a key is left out.
- Slow, F10 of the Actions line and `aeon slow RUN-ID|TASK [--cpu PERCENT]`: idle priority and a cap at 25% of the computer's processors for a task's whole tree. `aeon slow --off`, or the same key, gives it back what it had, from any later Aeon.
- `aeon freeze`, `aeon resume`, `aeon halt` and `aeon priority`, by run ID or task, and the same in the view: for runs of `aeon run` and for tasks with a process tree of their own. A frozen task says `frozen` and is not stalled. Priority sets processor and memory together and names what the system refused.
- A run stopped on request, by `aeon halt`, `aeon stop` or the view, no longer counts as failed in the ledger and the header; a run the watchdog stopped still does.
- The live view draws on while it stops a run; it stood still for up to 35 seconds.
- A run whose records name no agent is no longer a provider "Unknown" in `aeon top`. `l` opens the list of such runs and of those left out, to restore, strike or review them, and `aeon strike --list` names them; `aeon ledger verify` and `aeon ledger audit` count them. Once a later record names the agent, the run is that agent's.
- A finished or struck run leaves the live view five minutes after its end; a flagged one stays until it is decided. The line names the task and ends with the seconds since the end (`Finished T1813  42s ago`), the details also the run ID. Older runs stay behind Strike on the provider's row and in its details, and alone no longer keep a provider in the table.
- A session's agent that was given another task shows that one, with `started as` before its first title. Where its session only wrote about other tasks, the first task itself is marked `started as`.

- `aeon ledger anchor add NAME FILE` notes the ledger's newest number and hash in a file on another disk or machine, by itself and at most once an hour (`--every`). `aeon ledger verify` compares: an end that was cut off, a ledger made anew from some record on and one replaced by another show as broken, with the place and time of the note. `--anchors FILE` compares with a copy. A place that is away, full or slow never costs or delays a record. `list`, `remove`, `now` and `print` do what they say. The [ledger manual](docs/manual/ledger.md#aeon-ledger-anchor) says what stays open.
- Every record and event has a number, the hash of the one before it and its own: one chain per state dir. `aeon ledger verify` says whether it is whole or the first place that is wrong (changed, missing, inserted, out of order, cut at the end), `aeon ledger head` prints number and hash to be kept elsewhere, and `verify --head` compares. Older files stay as they are and are sealed by the first new record. A broken chain never keeps a record out: a `break` record names the fault, and reports, ratings, costs and the live view say so. Lines that an older Aeon writes into the same folder count as before and are told.
- A write that was cut off no longer spoils the record after it: that one gets a line of its own.
- What a run used of its plan is a record too, so that a deleted `records.db` gets these rows back.

- What a run prints is written with secrets blanked: `stdout.log`, `stderr.log`, `acceptance.log`, the copies of the brief and of `REPORT.md`, the events and what `aeon run` passes on to a file or another program. A terminal still shows the output as it came. Secrets split over reads, lines or colour codes are found, and so are the values of environment variables with a telling name. It is a net with holes, not a guarantee; the [run manual](docs/manual/runs.md#secrets-in-run-logs-aeon-log---scrub) says what it cannot see.
- `aeon log --scrub RUN-ID|--all` counts the secrets in logs written before, and blanks them with `--yes`.
- The list of what counts as a secret knows more providers, whole `Authorization:` and `Cookie:` headers, private keys inside one line and `curl -u`. It leaves alone hashes of 56, 64, 96 and 128 digits, tool and message IDs, long names in code, placeholders such as `$TOKEN` and `key=` in front of ordinary text, and keeps the quotes of a JSON value, so the JSON stays valid.
- Preview and undo filtered strike batches. F7 and clicks in the live view open feedback and review. Programs can propose exclusions with evidence and a fix through the CLI, record events or MCP. Matching failures show the fix and reports rank exclusion reasons by frequency.
- `aeon strike RUN-ID... --reason TEXT` takes invalid runs, benchmark attempts and whole passes out of every figure; `--undo` lets them count again and `--list` shows them. Nothing is deleted or rewritten. Ratings, profiles, reports, costs per task, tuning and the benchmark reports say how many runs they left out and why (`left_out`), and an agent with no other run is "not measured", never 0 %.
- A run that ended by its setup, a refused permission, a limit or the provider no longer counts against the model, nor does one whose correction names such a failure. Three in a row for one agent are reported once as a setup problem.
- `aeon run` and the benchmarks keep what explains a run: model and effort asked and used, CLI and version, command line, time to first output, bytes printed, files changed, the last 2 KB of each output and the cause with the line it came from. Secrets are blanked and the prompt is kept as a path or hash. Exit code 0 with a refused tool, no output or no change is no success.
- `aeon run --explain RUN-ID [--json]` says what was asked, what happened, the likely cause, whose fault it is and what to do next. For an old run it names what was not kept.
- Benchmarks of agy work on Windows: agy matches a plain command rule only against that exact text there, so it was refused `python test_solution.py` and the attempt ended with nothing done. It now gets an anchored pattern. Attempts refused this way are void when read, and three in a row end a pass.

- `aeon rating` shows test, real-work and combined scores for each agent, model version, effort and role. It reports uncertainty, changes and checked work per dollar and weekly quota point without starting a run.
- `aeon bench rate`, in explicit benchmark mode: a rating within the minutes you give. It checks the setup first, adjusts task difficulty as results arrive and reports a score per role with a 95% interval. Letter grades require 30 judged tasks.
- The test book imports two pinned public sources from a local cache: planning tasks (trips, meetings, calendars) for the orchestrator role and accessibility page repairs for UI and docs. Every answer is checked by rules in Rust; tasks whose reference cannot be verified are dropped and counted.

- Aeon tells four conditions of runs apart, each from the run's log and the OS: lost (started, never ended, no process carries it), orphan (its `aeon run`, or the session that started the agent, is gone), leftover (it ended, processes it started still live) and stalled (30 minutes awake without output, processor use or a file change). The live view shows one line under the provider, only while there is any; it unfolds to rows, and F9 or `x` stops the selected one after a yes. `aeon runs --json` and the MCP tool `runs` carry the same as `zombie`.
- A run seen lost by two scans a minute apart gets one closing event. It counts neither as landed nor as failed.
- `aeon stop RUN-ID` also ends what is left of a run whose `aeon run` is gone, compares number and start of each process first, and refuses what the run is not recorded to have started. Without `--root` it looks where the event log says the run logs.
- On Windows, a program that may not be opened, such as an elevated one, is no longer listed as a run's process when the number of its gone parent passes to one.
- `actions.jsonl` records the start of each process, and which `aeon run` and which start of the machine it belongs to.

- A task may belong to any project: a name of 1 to 64 letters, digits, spaces and `_ - &`, with sub-projects after a dot, as in `T12::Website`. Until now `aeon run` and `aeon event` knew only the projects of Aeon's own authors. `aeon record file projects PATH` keeps a list of yours, and then a name that is not on it is refused; names are compared without case.
- `aeon stop` waits until the run ended, up to 35 s. It gave up after 5 s with "stop not acknowledged", though an agent that does not end when asked, as most on Windows, is ended by force only after 30 s. Of a lost run `aeon stop` and `aeon signal` say at once that nothing of it is running any more.
- On Windows `aeon run -- codex ...` also starts a command that npm installed as a script (`codex.cmd`).
- A usage error shows the help of its command instead of all of it, and `aeon --help` says what `AEON_HISTORY_DIR` and `AEON_HOME` are: the second moves the agent registry alone. `aeon ledger build` and `aeon ledger cost` work before anything was recorded, and the errors about missing run logs, market prices, projects and event names say what to do.
- README.md has first steps for a new user.

- Aeon removes its own old leftovers from the system's temp folder when the live view, `aeon run`, `aeon bench` or `aeon tune` starts: the work folders and stop files of an Aeon that was killed, once they are older than a day and that process is gone. Nothing else there is touched and no link is followed.
- The folder of a benchmark attempt in the temp folder is named `aeon-bench-...`, that of a test book check `aeon-book-...`; both had no `aeon-` before. A folder that Windows does not let go at once is tried again for up to 5 s.
- On Windows, saving the prompt tuning state or `records.db` waits up to 5 s for a file that a scanner or another program has open. It gave up after a second or less with "Access is denied".

## 1.0.0a (2026-12-22, alpha)

The first release, an alpha. The command set is frozen: `aeon --help`, the [command reference](docs/manual/commands.md#release) and
skill/references/commands.md list the same commands. The licence is
BSD-3-Clause (LICENSE); before this release it was 0BSD. The evidence per component
is in [docs/1.0-RELEASE-REVIEW.md](docs/1.0-RELEASE-REVIEW.md).

### Components

- A1-CORE: agent recognition and the Linux and Windows baselines.
- A1-VIEW: the live view, `aeon top`: panes per agent, keyboard navigation, layouts for narrow and short terminals, the terminal put back on signals.
- A1-VALUE: lines live, on branches and landed, and the cost per accepted task.
- A1-BRIEF: superseded by the hourly report and the MCP server; `aeon export --brief` still writes the efficiency snapshot.
- A1-REPORTS: built-in reports, `aeon report`: hourly, weekly, ledger and agent.
- A1-MCP: `aeon mcp`, an MCP server over standard input and output.
- A1-DEEP: opt-in deep collectors, eBPF on Linux and ETW on Windows, off by default; transfers are counted per run.
- A1-WRAP: `aeon run` keeps a worker's process tree together and logs its actions.
- A1-SUPERVISE: `aeon runs`, `aeon watch` and `aeon stop` for orchestrators, with policy flags.
- A1-WATCHDOG: quiet, stall and cap limits per run, and finished but unreviewed runs on the hourly cover.
- A1-SKILL: the skill for AI agents and its references, checked against the code.
- A1-BENCH: `aeon bench`, a pinned local suite; trials run only with `--mode benchmark`.
- A1-PROFILE: `aeon profile`, measured strengths and weaknesses per agent and model, without a ranking.
- A1-LEDGER: `aeon ledger`, one database of all agent work with true cost, survival and audit.
- A1-ARCHIVE: closed ledger files and old logs archived, verified and then removed.
- A1-MARKET: market rates with dated prices and manual sources.
- A1-MARKET-BASKET: the basket price of one solved task.
- A1-PROMPT: model tiers, the prompt compiler and the scaffolding controller, `aeon prompt` and `aeon tune`.

### Landed beside the components

- `aeon scan` finds the installed agent CLIs and turns read-only usage probes into readings; a refused probe is recorded as failed, never as a figure.
- `aeon dispatch` sends a dispatch request to the `aeon-dispatch` node, which admits or refuses it and audits the decision; it does not schedule.
- `aeon signal` sends a run a control signal through liminal-net.
- `aeon run --a2a`, `aeon event`, `aeon card` and `aeon protocols`: A2A tasks and CDEvents.
- `aeon agents`: Aeon's own agent registry, instance store and system event collector, with every agent process in the live view.
- `aeon record` and the state dir: Aeon keeps its own data and no longer reads the planning tree. `aeon record instance` adds an agent known from recorded history.
- The live view's providers fold with Left, Right and Space, or all at once with F5, and a key bar on the last row shows what each key does now; F1 lists every key. Left and Right no longer move the selection, Esc no longer quits, and `m` is gone.
- `--log LEVEL` of `aeon bench run` and `aeon tune`, or `AEON_LOG`: what a pass does while it runs, on stderr, at the levels off, error, warn, info, debug and trace; stdout stays the result alone.
- Every command that reads recorded data reads the state dir: `aeon quota`, `aeon history`, `aeon export` and the `aeon bench` commands read the current directory before. Results of an earlier `aeon bench run` stay in the folder it was started in; name that folder with `--root`.
- Errors about a missing or damaged state file name the file, and one broken task file no longer hides the other queues from MCP clients.

- The live view is one table: the known providers always, a model only while it runs, and every running job once under its model, with its background agents under it. A job says its task ID, `TASK` or `CHAT`, its name, and whether it runs in an app or a terminal; process IDs and per-process figures moved to the details. The separate RUNS and process rows are gone, with the `r` and `i` keys.
- A run started with `aeon run --task ID::PROJECT` shows its task, state, tokens and cost in the live view again, and is no longer taken for another agent when its process ID is lower than its parent's.
- The Codex desktop app is counted with all its processes, and a recorded OpenRouter balance shows.

- BALANCE and PACE use the newest plan reading of either store, the event files or records.db. The live view read only the event files, so it showed an old Codex reading while `aeon run` stored newer ones in records.db. `aeon quota`, `history`, `export`, the reports, the policy caps and MCP `quota` take their readings from the same place, and Codex's `primary` limit is called `weekly` where it is one.
- A reading whose window has reset is `unknown` everywhere, with the last good figure; a reading older than an hour says so on the provider's second line, as in `read 3h ago`.
- A failed probe no longer hides a good reading whose window has not reset: balance and pace stay, and the second line says how old the reading is and that the probe failed, as in `read 2h ago, probe failed`. The same holds for dollars, which have no reset. `aeon quota --json`, MCP `quota` and the hourly report carry the failure as `probe_failed_at`; `unavailable_since` now means only that nothing current is known, because the window ended or there never was a good reading. `aeon tune` starts no paid pass on such a reading.
- A pay-as-you-go account (OpenRouter) shows a dash for PACE, in the live view and, for its clients, in the hourly report's table, instead of a run-out date or a rating. The hourly report keeps its ETA column, and its JSON fields are unchanged.
- A usage probe may take 20 s, in `aeon scan`, the live view and `aeon run` (5 s and 15 s before); a version call still 5 s. `grok usage --json` of Grok 2.0.25 starts a background service first and was recorded as "no answer". The live view scans on a thread of its own, so a slow probe delays neither the screen nor a key.
- `grok usage --json` of 2.0.25 with its fractional percentage is read whole and shown rounded, as in `96.6%`, in the live view and `aeon quota`.
- A job's name stands in double quotes in the live view.
- The Grok Bot desktop app is recognised: one line under Grok with its load, and a row for each open conversation.
- The live view reads Codex's and Grok's newest plan readings from their own files once a minute, as `aeon quota` does. On Windows an Aeon started by a packaged app has a private `records.db`, so the view in a terminal could show an 18 hour old balance.

- Aeon's own runs reach its database: the live view, `aeon run` and `aeon event` add the runs and outcomes of `events.jsonl` to the tables of `records.db` from where the last pass stopped, and the first pass adds the earlier ones. `aeon history`, `aeon report` and the live view's landed and failed counts use the same runs. The counts are now runs, not tasks, and history counts a landing on the day it landed. `records.db` has a version (`PRAGMA user_version` 1) and the new columns `dispatch.project` and `output.decided`; its rows stay.
- `aeon event` takes `--commit`, `--added`, `--removed`, `--test-lines`, `--code-lines` and `--cost`, and MCP `event` the same; a failed run's last event carries its exit code as `liminal.exit`.

- `aeon --installed` prints the agent CLIs the last `aeon scan` found, `--json` included; they are no longer part of the live view.

### Renamed

- Before 1.0 the program had another name; it is now Aeon and its binary is `aeon`. The former name is gone: no second binary, only `AEON_*` variables, no copy of a former state or config folder, and no reading of files written under that name. In a benchmark result the build stands in `harness.aeon`.
