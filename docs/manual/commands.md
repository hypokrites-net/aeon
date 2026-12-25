# Command reference

[Manual](README.md)

## Contents

- [Release](#release): every command, one line each

## Release

This is an alpha; [CHANGELOG.md](../../CHANGELOG.md) lists what it holds. Every command of 1.0.0a is
still there. Each line shows one invocation and the list has every command of `aeon --help` (tests/skill.rs
fails when either side lacks one). Replace uppercase arguments with your own values. The CLI and MCP server
both report the version from Cargo.toml: `1.1.1.52a` is written `1.1.1-a.52` there. The numbers are
MAJOR.MINOR.SUB.REVISION: an odd SUB is a build in development, an even one a release, and REVISION counts
the builds.

- `aeon --version` prints the installed version.
- `aeon setup` looks at what is set up here and asks for [what is missing](settings.md#aeon-setup), one question at a time.
- `aeon --setup` does the same.
- `aeon setup --check` only looks and says what is good, missing or wrong; `--json` prints it as JSON.
- `aeon install` copies the program into your own folder of programs, so that `aeon` starts it everywhere; `--to DIR` names another folder and `--replace` puts it in the place of another Aeon there.
- `aeon --installed` lists the agent CLIs the last `aeon scan` found, with version, provider, probe state and path; `--json` prints them as JSON. It starts nothing.
- `aeon --help` lists commands and options.
- `aeon -h` does the same.
- `aeon help run` shows the lines of one command and `aeon help ledger anchor` those of one action, as `--help` after the command does.
- `aeon top` opens the live monitor, also the default when you run `aeon`; it only monitors. `aeon top --look` shows the same in [panels](screen.md#panels), `aeon top --classic` as one list.
- `aeon top --quit` ends the live monitor from the command line, and says so when there is none; it takes no other option. `aeon top` [stays in the background](screen.md#in-the-background) when its window closes, and the next `aeon top` shows it again. Agents and what `aeon run` started are not touched by either; where such runs go on, it says how many.
- `aeon serve` holds the live monitor [in front without a window](screen.md#in-the-background), for a service manager; `aeon top` shows it.
- `aeon deep status` checks the state of deep monitoring.
- `aeon deep start` arms deep collection for the next `aeon run` (needs admin on Windows and the eBPF helper on Linux).
- `aeon deep stop` cancels the request or detaches a running collection.
- `aeon completions zsh` prints the zsh completion script.
- `aeon chat PROVIDER` reads one message from standard input and prints the answer of the [chat](chat.md) with that provider as it comes; `--model MODEL` and `--effort EFFORT` choose among what the agent registry has, from that turn on, and `--new` begins a new conversation. `aeon chat --list` shows the providers with their models and efforts, the name and ID of each conversation, and which provider is not available and why.
- `aeon run --agent NAME --task ID::Website --run-id RUN-ID --log DIR -- COMMAND` runs a command and records its output; `--a2a FILE` takes the task as an A2A message instead, and `--background` runs it [without a window](runs.md#runs-without-a-window) and returns at once with the run's ID.
- `aeon log --follow RUN-ID` prints what a run prints, as it prints it, until the run ends.
- `aeon run --explain RUN-ID` says in plain words what was asked of a run, what happened, the likely cause, whose fault it is and what to do next; `--json` prints the same as JSON.
- `aeon log --scrub RUN-ID` counts what looks like a secret in the logs of an older run, with `--all` in those of every run; `--yes` blanks it.
- `aeon validate RUN-ID` says that a run counts, whatever was said about it.
- `aeon invalidate RUN-ID --reason TEXT` takes a run out of every figure; `aeon strike` is another name for it.
- `aeon dispute RUN-ID --reason TEXT` says that a decision about a run is wrong; `--settle valid` or `--settle invalid` is the administrator's answer.
- `aeon dispute --list` lists the open disputes.
- `aeon identity create NAME --kind person` makes an identity with a signing key, in the security chip where one works; `--keep chip|software|own` chooses.
- `aeon identity add NAME --public-key FILE` gives one to a key you made yourself.
- `aeon identity list` shows who may sign, with fingerprint, kind of key and who vouched.
- `aeon identity vouch NAME` adds your word for an identity.
- `aeon identity retire NAME` withdraws a key.
- `aeon identity rotate NAME` replaces a key by a new one, signed by the old.
- `aeon identity recovery --file FILE` makes the administrator a recovery key, for the day theirs is lost.
- `aeon identity recover --file FILE` gives them a new key with it.
- `aeon identity require on` asks for signatures on everything; `off` ends that.
- `aeon identity lookup FINGERPRINT` says whose key it is; six characters of it are enough, and `--key FILE` takes the public key instead.
- `aeon identity lookup FINGERPRINT --online` also asks the addresses you set, and says which before it does; `--source NAME` asks one alone, and `--save NAME` keeps the key under that name.
- `aeon identity source add NAME URL` sets such an address: a page of SSH keys, or a PGP key server.
- `aeon identity source list` shows them, and asks nobody.
- `aeon identity source remove NAME` forgets one.
- `aeon identity keyring attach FILE` lets Aeon look up names in your own file of public keys, which grants them nothing; `--name NAME` calls it something else than the file.
- `aeon identity keyring list` shows the attached files, their keys, and what has changed since.
- `aeon identity keyring detach NAME` forgets one, and leaves the file as it is.
- `aeon doctor` says which security chip this computer has, what it can do and why it can't be used, and which keys have to be moved before Windows stops opening them; `--json` prints it as JSON.
- `aeon config list` shows every [setting](settings.md) with its value and where that comes from; `--json` prints them as JSON.
- `aeon config get NAME` prints the value of one, such as `screen.look`.
- `aeon config set NAME VALUE` writes it to the settings file, `.aeonrc` in your home folder.
- `aeon config unset NAME` takes it out of use there.
- `aeon config path` says where that file is.
- `aeon strike RUN-ID --reason TEXT` takes a run or a benchmark attempt out of every figure without deleting it.
- `aeon strike --undo RUN-ID` lets it count again.
- `aeon strike --list` lists exclusions and batches with their reasons, and the runs whose records name no agent.
- `aeon flag RUN-ID --by NAME --reason TEXT` proposes an exclusion for review.
- `aeon runs --json` lists supervised runs.
- `aeon watch --json` monitors supervised runs.
- `aeon stop RUN-ID` stops a run with everything it started and waits until it ended.
- `aeon pause 50m` [pauses Aeon runs](runs.md#pause-and-resume).
- `aeon resume` resumes them early.
- `aeon freeze RUN-ID` stops a run or task where it is. This and the next three are off until they have been tested. See [Freeze, halt and priority](runs.md#freeze-halt-and-priority).
- `aeon halt RUN-ID` ends it.
- `aeon priority RUN-ID low` sets its processor and memory priority: high, normal, low or idle.
- `aeon slow RUN-ID` caps its processor time; `--off` gives it full speed again.
- `aeon hibernate RUN-ID 2h` ends the processes of a task whose tool can go on with its session, for two hours or without a time until it is woken, and so gives its memory back. Off until tested, like freeze. `--list` shows the tasks that sleep, `--dry-run` what would come free, `--trim` moves the memory of a frozen task to disk. See [Hibernate and wake](runs.md#hibernate-and-wake).
- `aeon wake RUN-ID` lets a task that sleeps go on where it was, also after a restart of the computer.
- `aeon target Claude 100 --by "2026-12-24 23:00" --why TEXT` moves the date an agent's pace counts to, here because its week ends early; Aeon presses nothing at the provider. `--clear` takes it back, and `aeon target` alone shows what holds. See [another date than the reset](usage.md#another-date-than-the-reset-aeon-target).
- `aeon sign message.json --as NAME` puts such a message into a signed envelope for another computer or account.
- `aeon apply envelope.json` checks an envelope and carries it out once; `--dry-run` only says what it would do.
- `aeon signal RUN-ID TERM` (or INT, HUP, QUIT, KILL, USR1, USR2, STOP, TSTP, CONT) sends a run a control signal through its liminal-net object `aeon-run-<control>`. TERM, INT and HUP are its graceful stop (also published as the stop file, as `aeon stop` does; the stop file is the only path across WSL and Windows); QUIT dumps the tree then kills it; KILL kills it; USR1 writes a checkpoint row; USR2 reloads its limits; STOP and TSTP pause it (cgroup freezer or SIGSTOP to the group on Linux, the job's threads suspended on Windows; the watchdog and timeout clocks stop) and CONT resumes it. Other signals are refused. A wrapper without the object (an older build) fails with "this wrapper has no signal support" for any signal but the stop verbs. Every control signal is one `signal` row with its sender in `actions.jsonl`; a sender inside the run's own tree is refused.
- `aeon sessions --agent codex --json` lists local sessions for an agent.
- `aeon ledger build` builds the ledger database.
- `aeon ledger --json FILE` replays one ledger file.
- `aeon ledger survival` measures how many landed lines are still there after 7, 30 and 90 days.
- `aeon ledger audit` compares the survival rows with the previous copy of the database.
- `aeon ledger nightly` runs build, survival, audit and archive in order.
- `aeon ledger cost --json` prints the true cost per task.
- `aeon ledger report --json` prints lines per 10 cents and value per task, agent and model.
- `aeon ledger archive --dry-run` shows which closed ledger files and old log days would be archived; without the switch it archives them.
- `aeon ledger verify` checks that no record was changed, taken out, put in or moved since it was written.
- `aeon ledger head` prints the number and hash of the last record, to be kept elsewhere.
- `aeon ledger anchor add NAME FILE` keeps such notes in a file on another disk or machine by itself, so that a cut-off end or a ledger made anew shows.
- `aeon ledger anchor list` shows these places and when each got its last note.
- `aeon ledger anchor remove NAME` stops using a place; its file stays.
- `aeon ledger anchor now` adds a note at once.
- `aeon ledger anchor print` prints the note, to be sent on by your own means.
- `aeon quota --json` prints the newest plan usage reading per agent and window.
- `aeon machine` shows the load of this computer, and a grade from F to AAA for how well it suits the agents' work (see [`aeon machine`](hosts.md#aeon-machine)); `--json` prints it as JSON.
- `aeon machine record` takes the readings for it where no view runs.
- `aeon machine off` ends them, `aeon machine on` begins again.
- `aeon host list` shows the computers that records were made on ([more](hosts.md#aeon-host)).
- `aeon host show` shows what this one, or the one you name, is made of, with all revisions.
- `aeon host name ID` gives this computer the name you choose.
- `aeon host claims-earlier` says that the records from before Aeon knew hosts are of this computer.
- `aeon host import FILE` brings in the hosts of other computers.
- `aeon agents list --json` prints Aeon's own agent registry.
- `aeon agents add NAME --host HOST` enrols an agent.
- `aeon agents set NAME --default MODEL` changes an agent's entry.
- `aeon agents remove NAME` takes an agent out.
- `aeon agents import FILE` enrols every agent of a roster file once.
- `aeon report list` lists available reports.
- `aeon report hourly json` prints the hourly report.
- `aeon report weekly json` prints the weekly report.
- `aeon report ledger json` prints the ledger report.
- `aeon report agent --agent NAME json` prints the report of one agent.
- `aeon report usage` says who used how much of an account that several share; `json` prints it as JSON.
- `aeon history --json` shows recent monitoring history.
- `aeon export --brief FILE` writes an efficiency snapshot.
- `aeon market show --json` displays the market snapshot.
- `aeon market basket --json` prints the cached market basket.
- `aeon market refresh` rebuilds the comparison rates and may fetch missing feeds; `--offline` keeps it off the network.
- `aeon profile --json` shows agent profiles.
- `aeon queue list --json` lists queued tasks.
- `aeon queue tag TASK --kind KIND` sets a task's tags.
- `aeon prompt compile TASK` prepares a prompt for a task.
- `aeon prompt ab --json` compares prompt templates over judged runs.
- `aeon prompt set --agent NAME --template ID` records your own choice of template or level.
- `aeon prompt select --agent NAME --model MODEL --json` prints the prompt class, tier and template for a dispatch.
- `aeon prompt tune-step --dry-run --json` shows the next scaffolding level per agent and model.
- `aeon tune --agent NAME --dry-run` previews tuning changes for an agent.
- `aeon tune show --json` prints the stored tuning parameters.
- `aeon bench report --json` summarizes benchmark results.
- `aeon bench run --mode benchmark --agent NAME` runs benchmark trials.
- `aeon bench rate --mode benchmark --agent NAME` rates an agent within the minutes you give.
- `aeon rating` shows running ratings and checked work per dollar and weekly quota point.
- `aeon bench import RESULT-DIR` adds a saved result directory to the tuning state.
- `aeon bench failures --json` prints failure rates by feature.
- `aeon bench schedule --json --roster FILE` plans benchmark jobs without starting them.
- `aeon bench verify --suite NAME` checks a suite's snapshots and answers.
- `aeon bench book add --from FILE.jsonl --out DIR` checks tasks you wrote yourself and adds them to a private book.
- `aeon mcp` serves MCP requests over standard input and output.
- `aeon event change.merged --task ID::Website --run-id RUN-ID --commit SHA` says that a task landed, and `--reviewer NAME`, `--title TEXT` and `--at TIME` say who reviewed it, what it is called and when it landed (see [Landed or rejected](ledger.md#landed-or-rejected-the-one-call-of-a-dispatcher)); other names publish the other CDEvents stages.
- `aeon dispatch --agent codex --task T1::Website --brief briefs/T1.md --base main --dry-run` sends a dispatch request to the `aeon-dispatch` node (it does not schedule); `--dry-run` prints the message instead; unknown agents and absolute brief paths are refused.
- `aeon card` prints Aeon's A2A Agent Card.
- `aeon scan` finds the installed agent CLIs (PATH and known install places), records each one's version and first/last seen in installed.json, turns read-only provider probes into readings, and writes into the ledger what is new about a tool.
- `aeon tools` lists the tools the ledger knows on this computer: for which system account, signed in to which provider account, since when; `--json` prints it as JSON (see [Whose account](usage.md#whose-account-aeon-tools)).
- `aeon tools name TOOL NICKNAME` gives the account that a tool uses a name of yours; `aeon tools name TOOL --clear` takes it away.
- `aeon tools pair SYSTEM-ACCOUNT` counts another account of this computer and this one as one; `aeon tools unpair SYSTEM-ACCOUNT` ends that.
- `aeon protocols` lists the standards, versions and types Aeon understands.
- `aeon record probe --agent Claude --window weekly --used-pct 40 --resets-at 2026-12-21T00:00:00Z` records a quota reading in the state dir.
- `aeon record statusline` stores Claude's share of its plan from what Claude Code hands to a status line on standard input (see [Claude's own figures](usage.md#claudes-own-figures)).
- `aeon record balance --agent NAME --usd-remaining N` records an account balance.
- `aeon record created --run-id RUN-ID --orchestrator NAME` says whose task a run is, before it starts.
- `aeon record event JSON` records a ledger event.
- `aeon record instance --agent NAME --client claude --model M --runs 3 --last-seen 2026-12-20T00:00:00Z` records an agent known from recorded history, so the live view lists it.
- `aeon record file NAME PATH` records a settings or task file.
