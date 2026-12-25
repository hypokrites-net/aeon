# Hosts

[Manual](README.md)

## Contents

- [`aeon host`](#aeon-host)
- [`aeon machine`](#aeon-machine)

## `aeon host`

Every record names the computer it was made on, so that times and
speeds of different computers are never mixed up unseen. There is nothing to
set up: the first record makes the host, with an ID by chance like
`host-3fa9c1d2`. Choose your own:

```sh
aeon host name desk
aeon host show
```

```
desk#1  (this computer)  since 2026-12-23T08:00:00Z

desk#1  since 2026-12-23T08:00:00Z
  system   Acme Tower
  board    Acme B1
  bios     1.2.0
  cpu      Acme 8-Core
  cores    8
  threads  16
  memory   64 GB
  modules  32 GB AC-32-X ACME at 4800; 32 GB AC-32-X ACME at 4800
  gpus     Pixel 5
  disks    Fast SSD 2000 GB
  nics     Wire 2.5G
  os       Windows 11 10.0.26100
```

- **Never kept:** serial numbers, addresses, the name of the computer or of its
  users. `aeon host name` refuses these names as an ID.
- **Revisions.** Aeon looks at the parts before its first record of a day.
  When one is another than before, it writes the next revision (`desk#2`), and
  records name that one from then on. Nothing is rewritten. What is plugged in
  for a while (docks, USB disks, virtual adapters) makes no revision, nor does a
  part that cannot be read. An update of the system or the BIOS does.
- **What cannot be read** says why. Under Linux only root can read the memory
  modules, and Aeon never asks for more rights.
- **One state dir is one host**, tied to the key of its machine
  ([how](../PROTOCOL.md#hosts)). Windows and WSL on one computer have a state
  dir each unless you say otherwise, so they are two hosts.
- **Older records** name no host and stay valid. When they are all of this
  computer, say so once with `aeon host claims-earlier`: they are shown as
  `desk (stated later)`. Once there is an administrator, only they can.
- **Other computers.** `aeon host import FILE` takes one JSON object per line,
  `{"ts":TIME,"event":"host","host":ID,"rev":N,"hardware":{...}}`, with the
  parts in the form of `aeon host show --json`. It takes all lines or none,
  keeps no field that it does not know and says which, and refuses what looks like a
  serial number or an address. If such a host is this computer after all:
  `aeon host name ID --same`.

`aeon rating`, `aeon profile` and `aeon report NAME` put all hosts together and
say so when there are several. `--host ID` (also `ID#REVISION`, or `"no host"`)
takes the runs of one, `--by-host` makes the report for each. A run of another
host is then in `left_out`. The cost of a task in the ledger report stays that
of the whole task. Readings of a plan or an account are of the account, on
whichever host they were made.

## `aeon machine`

Shows how loaded this computer is and how well it suits the work that agents
do on it. `aeon machine --json` prints the same as one JSON object. It needs
no administrator rights, starts no program and opens no connection.

```
Computer B: memory is short 14% of working time
  mostly by the agents' own need
  between 13% and 16%, by 2000 stretches of working time in 14 days
```

- What is graded is shortage, not size: the share of the working time in which
  something held the work up. Working time is when an agent works, or a
  build, test or benchmark that it started. The grade is 100% less that share:
  AAA above 98, AA from 95, A from 90, B from 80, C from 70, D from 60, F
  below. The computer has the grade of its weakest resource: processor,
  memory, disk or network.
- There is no grade before 30 stretches of ten minutes with working time in
  the last 14 days; until then it says `measuring, 12 of 30`. The true share
  lies between the two figures given 95 times in 100. When that spans more than
  one letter, the grade shows both ends, as in `B to A`. A computer on which nothing was
  ever short needs about 190 stretches for a plain `AAA`.
- "By the work" grades builds, benchmarks, tests and chat by themselves. What
  agents did is told from the programs that ran, by name and first argument
  (`cargo test`, `npm run build`); a moment counts for the heaviest of them.
- "Other programs" are all that are no agents and were not started by one.
  Aeon says whether the agents or they took more while something was short.
- "What would help" comes from these measurements alone, as in `3 builds at
  once fit in memory; the 4th was short 60% of the time`.
- A figure that can't be read shows as `-`, or `null` in JSON, never as 0, and
  "Not read" (`missing`) gives the reason. No system tells network bytes per
  program without administrator rights, so they stand per adapter only.
- To compare two computers, compare their `--json` files. They are comparable
  when their `rules` are the same.

The readings are taken every 5 seconds while `aeon top` runs, by one Aeon
however many run, for well under 1% of one core. Where no view runs, `aeon
machine record` does the same in the foreground, `--minutes N` for so long;
`--json` prints every reading. Ended with Ctrl-C it loses the minutes since
the last full ten. The records are in `machine.jsonl` in the state dir: a line
of a few hundred bytes for ten minutes with working time, kept 90 days, with
seconds and shares and no names of programs, files, sites or windows. `aeon
machine off` ends all of this, in running views too, and keeps the records so
far; `aeon machine on` begins again.

What it can't tell apart:

- What runs in WSL, a container or a virtual machine is one program to the
  system around it, and so counts as other programs there. An Aeon inside
  tells it apart, but sees the load inside only.
- A process belongs to the agent below which it was seen once, also after its
  parent has ended, and so does what it starts. A build whose parent ended
  before anybody saw it counts as other programs. That is common on Windows
  with Git Bash: a program of its own, such as `timeout` in `timeout 60 cargo
  build`, is started by a shell that is gone within milliseconds. `cargo
  build` alone is not affected. `aeon top` lists the processes more often
  than `aeon machine record`, so it misses fewer.
- Memory in use counts what programs share once for each of them.
- What a program reads and writes counts, on Windows, what came from memory
  or went to another program too, so it can be more than the disks moved.
  Whose need was greater is told by it all the same.
- An agent that waits for its provider without any sign for more than a
  minute counts as idle.

The rules, each with its limit and the reason for it:

| Rule | Limit | Reason |
| --- | --- | --- |
| processor busy, from | 90% of all cores | below it a core was free, and a wait only the moment a thread needs to get one |
| and threads of agents waiting for a core, from | 1 | a full processor on which nothing waits is well used, not short |
| or, where Linux measures it, time in which work waited for a core, from | 10% of the time | a measured share is better than a look at one moment; less is the scheduler's own doing |
| memory promised, above | 90% of its limit | Windows refuses memory at the limit, whatever is free; where Linux promises without a limit, memory and swap in use count |
| or memory written out to disk, from | 1000 kB a second | a system tidies up in small amounts all the time |
| and read back in the same moment, from | 1000 kB a second | what goes out and is needed again at once makes work wait; one of the two alone does not (Windows counts files read on demand here too) |
| or, where Linux measures it, time in which work waited for memory, from | 10% of the time | it counts only waiting that more memory would have spared |
| a disk busy, from | 50% of the time | one slow answer of a disk that is mostly idle holds nothing up |
| and its waiting time, solid state, from | 10 ms | they answer within 1 ms alone and within a few ms under load; more is a queue |
| and its waiting time, spinning or of unknown kind, from | 30 ms | turning and seeking take up to 15 ms; twice that is a queue |
| and, where Linux measures it, time in which work waited for a disk, from | 10% of the time | writing in the background is slow without anybody waiting for it |
| and the agents' own reading and writing, from | 100 kB a second | a disk that agents do not use does not hold them up |
| while an agent waits for its provider: an adapter full, from | 90% of its speed | then the adapter is the narrow place, not the provider |
| or data sent again, from | 5% of all sent | a sound connection loses under 1 in 100; from 5 on it is slow however fast the provider is |
| if so many packets were sent again, from | 10 | fewer are attempts to reach something that is switched off |
| an agent waits for its provider when no program of it runs and it uses less than | 10% of a core | drawing an answer takes less, work of its own more |
| an agent works when its processes use, from | 2% of a core | an agent that waits for its user uses less |
| and it still works until it was quiet for | 60 s | a model may think for so long without a sign |
| readings, one every | 5 s | often enough for 120 in a stretch, seldom enough to cost under 1% of a core |
| a reading does not count when it came later than | 60 s | the computer slept, and nobody knows what was in between; one short of memory may delay a reading, but not for so long |
| a stretch | 600 s | neighbouring seconds are alike; ten minutes are long enough to be a finding of their own |
| a stretch counts with working time, from | 300 s | half of it, or it is not a stretch of work |
| no grade before so many stretches | 30 | with fewer the grade could be any of three letters |
| stretches count for | 14 days | the work and the computer change |
| records are kept for | 90 days | long enough to look back over a quarter |
| so many builds at once fit when short, up to | 5% of the time | that is AA |
| and are too many when short, from | 10% of the time | that is no longer A |
| a number of builds at once says something after | 1800 s | a few minutes may have been one odd build |
