# How Aeon is built

Aeon is one program, `aeon`, in Rust for Windows and Linux. It shows which AI
agents run, records what they use and cost, and can start and stop one. This
page names its parts and the rules they keep. How to use it is in the
[manual](docs/manual/README.md).

## The parts

| Part | Where | What it does |
| --- | --- | --- |
| Command line | `src/main.rs`, `src/cli/`, `src/completions.rs` | The help text is the one table of commands: the check of the words, the help of one command and the shell completion are read from it. |
| Finding agents | `src/observe.rs`, `src/recognition.rs`, `src/linux.rs`, `src/windows.rs`, `src/lib.rs` | Reads the processes, says which belong to an agent, and gives each to the nearest agent above it. |
| Live view | `src/live.rs`, `src/live/` | The screen of `aeon top`. Drawing gets finished figures and opens nothing. |
| Runs | `src/run.rs`, `src/run/` | `aeon run` starts one command, holds everything it starts together, writes its log and ends it as a whole. `stop`, `pause`, `freeze` and the like ask it. |
| Load of the computer | `src/machine/`, `src/host/` | How busy the computer is, and which computer a record was made on. |
| Sessions and plans | `src/sessions/`, `src/agents/`, `src/discover/` | Reads the agents' own session logs, finds installed agents and asks for the use of their plans. |
| Ledger | `src/store/`, `src/chain/`, `src/ledger/`, `src/strike/` | Every record is a line in the state dir, chained to the one before it by a hash. `records.db` is an index made from the lines and can always be made again. |
| Identities | `src/identity/`, `src/sign/`, `src/seal/`, `src/envelope.rs`, `src/target/` | Who may say what in the ledger, signatures, locked texts and signed commands from elsewhere. |
| Reports | `src/report/`, `src/brief.rs`, `src/profile/`, `src/market/` | Figures made from the ledger. |
| Trials of models | `src/bench/`, `src/book/`, `src/prompt/` | Runs the same tasks with several models and grades the answers. |
| For programs | `src/mcp.rs`, `src/mcp/`, `src/protocol/` | The server for agents on standard input and output, and the shape of the [events](docs/PROTOCOL.md). |
| One way for all | `src/files.rs`, `src/clock.rs`, `src/names.rs`, `src/words.rs`, `src/quiet.rs`, `src/git.rs` | How a file is replaced, how the time, an agent's name, ages and sizes are written, and how a short command or `git` is run. |

`vendor/liminal-net` carries signals and requests between processes of one
computer, so that a run can be stopped by name on Windows as on Linux.

## From a process to the screen

New processes, their ends and their connections come as events: from event
tracing on Windows, from the process connector on Linux. Both need more
rights than an ordinary user has. Without them Aeon reads the list of
processes every two seconds, and the screen says so.

A process is known by its number and the time it started, so a number that
is used again is a new process. An agent is recognised by its program and
command line, never by a word in a prompt. A figure nobody gave is shown as
missing, not as zero.

## Processes of their own

Most work happens in one process. These are apart, each for a reason:

- **The keeper of a key** (`aeon --internal-key`) opens a private key, signs
  or opens one text and ends, so that no other part of Aeon holds the key.
- **`ssh-keygen`** signs with a key that an SSH agent holds. It has a limit of
  time and is ended when that is over.
- **The helper for deep events** (`aeon --internal-etw-helper` on Windows, the
  program in `linux-deep/` on Linux) runs with administrator rights, only when
  a person asked for it with `aeon deep start`. It writes no state.
- **The build timer** (`aeon --internal-build-timer`) ends a timed pause of
  builds that no `aeon run` carries.
- **Programs of others**: `git` for lines and commits, `curl` for prices, the
  agents' own programs, and the compilers of a trial.

## The rules

- **State.** What Aeon records is in its
  [state dir](docs/manual/settings.md#state-dir-and-aeon-record), and the log
  of a run in the folder that its `--log` names. Of other programs' files it
  reads the agents' session logs, and changes none.
- **Network.** Aeon listens on no port and opens no connection of its own,
  except that `aeon market refresh` fetches prices. An agent's own program,
  which `aeon scan` and the live view ask for the use of its plan, may.
- **Reads have a limit.** Every state file and every line is read up to a
  size (`src/bounded.rs`), and a file that is too large is named.
- **One writer.** A lock lets one Aeon at a time add to the ledger. Lines are
  added and never changed; a correction is a new line.
- **A file is replaced whole.** The new text goes to a file beside it, to the
  disk, and then takes its place. Under Windows that is tried for five seconds
  while another program has the old one open.
- **Days.** A day is a day in UTC. Only `aeon export --brief` has Pacific days.
- **Secrets.** Output and command lines are searched for keys and passwords
  before they are kept (`src/secrets.rs`). That is a net with holes.
- **Stopping.** A run is asked to end and has 30 seconds before everything it
  started is ended by force.
- **Exit codes.** 0 is done, 1 failed, 2 a wrong command line, and a few
  commands have codes of their own, which the manual names. `aeon run` ends
  with the code of its command.

## How it is tested

Tests run inside the test program, with invented records, a clock of their
own and invented processes. They start no process, use no network and touch
no real state dir. A test that needs a folder takes
`scratch::test_dir("name")`, which removes it at the end;
`tests/temp_folder.rs` fails for any other way to the temp folder.

What needs real processes is tried by hand: `cargo build --locked --bins
--example run_smoke` builds an example that starts some when it is run.

For every fix, take the fix alone out again and see that its test fails.
Nothing in the program may behave differently because a test runs it.
