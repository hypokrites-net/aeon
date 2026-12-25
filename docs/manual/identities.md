# Identities and signing

[Manual](README.md)

## Contents

- [Who decides](#who-decides-identities-and-signatures)
- [Keys in the security chip](#keys-in-the-security-chip)
- [Whose key is this](#whose-key-is-this-lookup-and-keyrings)
- [Asking key servers](#asking-key-servers-and-lists-online)
- [Runs that do not count](#runs-that-do-not-count-aeon-strike)

## Who decides: identities and signatures

Whether a run counts is for the one it was done for to say, not for the one
that did it.

| Who | May |
| --- | --- |
| The person a task is for | decide on its runs always, and overrule their orchestrator |
| The orchestrator that created it | validate or invalidate its runs, unless it also did the work |
| The worker | report the result, never judge it |
| Any other person, orchestrator or AI | flag with evidence, and dispute |
| The administrator, who set up this Aeon | settle a dispute, with a signed reason that everyone sees |

**Create your identity right after installing: the first person who has one
becomes the administrator**, whoever that is. On a computer that only you use
the harm in waiting is small; where others or their programs can write to
Aeon's folder, the first of them would be the one who settles disputes.

```sh
aeon identity create YOUR-NAME --kind person --recovery FILE
```

Nothing else has to be set up. Runs are recorded as before. When you have no
identity yet and first say that a run counts or does not, Aeon makes your key
and asks you; you are the administrator then. From that record on a decision counts only with a
signature of someone who may make it. Any other is kept, shown as refused with
the reason, and changes no figure. Decisions from before stay, marked
`unsigned`. A run that names no orchestrator is for you to decide on.

A flag waits for the one who may decide, whatever its evidence. Only what
Aeon itself reads from a CLI's own message (permission, limit, provider,
setup) leaves a run out at once, as Aeon's finding, and `aeon validate`
overrules it.

```sh
aeon identity create planner --kind orchestrator --model MODEL
aeon run --orchestrator planner --for Ana --agent NAME --task T12::Website --run-id RUN-ID --log DIR -- COMMAND
aeon invalidate RUN-ID --reason "The network was down" --fault setup --by planner
aeon validate RUN-ID
aeon dispute RUN-ID --reason "The tests did pass" --by NAME
aeon dispute RUN-ID --settle valid --reason "Seen in its log"
```

An orchestrator that starts its runs without `aeon run` records
`aeon record created --run-id RUN-ID --orchestrator NAME` first: a task that
is claimed after the run began does not count. `--model` is what keeps it from
judging its own work: the same model under another name is still the worker.
Give `none` for a program that is no model.

**Three kinds of identity.** A person, an orchestrator, a machine. Inside a run
none of the commands here that change something works, and a decision only
flags. Aeon looks at the processes above it for that, not only at a variable.
A worker has no identity: the machine signs how a run ended, with the agent and the model that
did it. Its key is made without a word with the first run. A person vouches
for the others with a signature, and more can vouch later; who did stands in
every identity. `aeon identity list` shows fingerprints as `ssh-keygen -l`
prints them. After `rotate` and `retire` older signatures stay good, and the
old key signs nothing new.

**Where a private key is.** Never in Aeon's own process. It hands over what is
to be signed and gets a signature back.

- A key in the computer's **security chip** (TPM) is made there and never
  leaves it. It is the first choice wherever a chip works
  ([below](#keys-in-the-security-chip)).
- A **software key** (Ed25519) is made, kept and used by a short-lived process
  of its own. A person's key is encrypted with a passphrase, which you type on
  the terminal each time you decide. It is never an argument or a variable.
  On Windows the outcome is encrypted for your account as well, without another
  question: a copy of the file
  [opens in no other account](#when-the-windows-account-is-gone), and nobody
  can try passphrases on it there. On Linux whoever gets hold of the file can try
  them, and so can a program under your account on either system: take a long one.
  With `--passphrase` you get such a key on Windows also where a chip works.
  The keys of orchestrators and machines ask nobody: on Windows they are
  encrypted for your account, in a folder that only the account can open;
  elsewhere they are files with the rights 0600 in a folder with 0700, and are
  refused when others can read them. It is the weaker kind, and is shown as
  `software key`.
- **Your own key**: `aeon identity add NAME --public-key FILE` takes the
  public half of a key for SSH (Ed25519, ECDSA P-256, RSA from 2048 bits).
  Your SSH agent signs, or else `ssh-keygen -Y sign`. A private key that is
  given by mistake is refused and not kept.

**Which key is it?** Every key has the name you gave it and a fingerprint,
`SHA256:...`. `aeon identity list` shows both, where the key is, what the
computer calls it there, and whether it is active or retired. Before a
person's key signs, Aeon names the key and all that it signs, on the terminal
and, for a key in the chip, in the question that Windows asks. A signed record
names the fingerprint, and `aeon run --explain RUN-ID` shows it beside the name.
A name that an active key has is refused for another one, also in other letters.

**When your key is lost.** A recovery key gives the administrator a new key,
and can do nothing else: it decides on no run and vouches for nobody.
`--recovery FILE` makes one with your identity, `aeon identity recovery --file
FILE` later, or another in its place. It is written once, to the file you
name, encrypted with a passphrase of its own. Aeon refuses its own folder for
it. Put the file where the computer is not, for example on a USB stick. The
ledger has only its public half.

```sh
aeon identity recover --file FILE
```

That retires the lost key and names the new one, in a signed record that
`aeon ledger verify` and `aeon identity list` show from then on. All that was
decided stays. The file can be used again. Who has both the file and its
passphrase can become you, and who has your key can name another recovery key:
use yours soon when a key was stolen. `aeon identity list` says in one line
when there is none.

The live view cannot ask for a passphrase, as the keyboard is its own: it says
which command to run. When the account has no key of a person at all, it says
that nothing was saved, or for a strike that only a flag was, and how the account
gets a key.

### When the Windows account is gone

Under Windows a person's software key opens only in the account that made it. In
a new account, after Windows was set up anew, or on another computer the key's
file may be there, from a copy or a backup of Aeon's folder, and still no
passphrase opens it. Aeon says so before you type one. The keys of orchestrators
and machines have always been kept like that.

Windows decides which changes to an account its encryption survives, and Aeon
can't tell beforehand. Microsoft's header for it (`dpapi.h`) says that it rests on
the user's logon, and that what it protects may roam to other computers where the
user's registry does. So do not count on the key after your Windows password was
reset or your account was moved. Where Windows does not encrypt for the account,
no key is made.

What helps is the administrator's recovery key, made before. Its file is
encrypted with its passphrase alone and opens on any computer, also under Linux.
Without it nobody can take the administrator's place. While no run is under way:

```sh
aeon identity recover --file FILE
aeon identity retire machine
```

The first command gives the administrator a new key. The second gives up the
computer's own key, which was lost as well, and Aeon makes a new one when it next
needs it; `aeon identity vouch machine` lets that one count for `require on`.
`aeon identity list` shows whether the old one had another name, such as
`machine-2`. Then the administrator retires the other keys that were lost, with
`aeon identity retire NAME`, and makes new ones with `aeon identity create`. All
that the old keys signed stays good. Under Linux a folder `keys/` that came along
needs the rights 0700.

A key that an older Aeon made with a passphrase alone goes on as it is, and a copy
of its file opens everywhere with that passphrase. `aeon identity rotate YOUR-NAME`
gives you one of the new kind, or one in the chip, and the old one signs nothing
more. An older Aeon can't use a key of the new kind: it says `this system does not
know how the key is kept`.

### Keys with the prompt of Windows

**Move them before April 2027.** Aeon used to let Windows ask for a person's
software key. Microsoft
[removes that prompt](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/ns-dpapi-cryptprotect_promptstruct)
in April 2027, and what was protected with it can't be opened after that.
`aeon doctor` and `aeon identity list` name each key that this is true for, the
second also with `--root DIR` for another folder than the usual one. Until then
it signs as before, and a new key takes its place with

```sh
aeon identity rotate YOUR-NAME
```

The new one is in the chip where one works, else it has a passphrase, which you
type twice; `--keep software` makes one with a passphrase in any case. After that
Windows asks for the old key one last time. All that it signed stays good.

Once the prompt is gone the old key can't name a new one any more: the
administrator then needs the recovery key, and others are retired and made
again. The keys of orchestrators and machines have no prompt and stay as they
are.

### What signatures do not stop

A program that runs under your account can ask for a signature with an
orchestrator's or the machine's key, as these ask nobody, and can write files as
you can. On a server give orchestrators and
workers accounts of their own. The question before a person's key is used does
not stop a program that already controls the account: it can ask when you
expect a question, read what you type, or put itself in Aeon's place. So read
what the question says, and say no when you did not just decide something.
Nor can Aeon know who sits at the keyboard, or
who made the first person's identity: compare its fingerprint with the one you
were shown. When the key of the last person is lost and there is no recovery key,
nobody can decide in this ledger any more.

`aeon identity require on` goes further: from then on a run counts only when
its task is signed by an orchestrator and its result by a machine that
somebody vouched for. It is off by default. `aeon ledger verify` checks all
signatures, and exits 4 when some are refused.

## Keys in the security chip

A software key can be copied by a program that runs under your account. A key
in the security chip (TPM) cannot: the chip makes it, signs with it and never
gives it out, so whoever wants a signature has to ask this computer for it.

```sh
aeon doctor
aeon identity create YOUR-NAME --kind person --keep chip
aeon identity rotate YOUR-NAME --keep chip
```

`aeon doctor` says which chip there is, what it can do, and why it can't be
used: absent, switched off, no right to it, locked, not fit, or without an answer
for 30 seconds. In every case it goes on with the keys that have to be moved. It
makes nothing. Without `--keep` a new key goes into the chip
where one works, and is else a software key; the answer says so, with the
reason. `--keep chip` makes a key there or none, `--keep software` a software
key, and `--keep own --public-key FILE` takes your own, as `identity add`
does. `rotate` moves an identity into the chip.

| System | Chip | Key | A person is asked by |
| --- | --- | --- | --- |
| Windows | TPM 2.0 | ECDSA P-256 | Windows, at each use |
| Windows | TPM 1.2 | RSA, 2048 bits | Windows, at each use |
| Linux | TPM 2.0 | ECDSA P-256 | Aeon on the terminal: a passphrase that the chip checks |
| Linux | TPM 1.2 | none, a software key instead | |

All sign SHA-256. A chip that can sign only with SHA-1 is refused for
signing. **So far all of this has been tested with made-up chips only**, not
with a real one; there was no computer with a TPM 1.2 at all.

- **Windows** keeps the key in its Microsoft Platform Crypto Provider, not
  exportable, as `Aeon NAME` and eight characters. `aeon identity list` shows
  that label. For a person's key Windows wants a PIN of its own when the key
  is made, and asks for it at each use; it asks twice at first, as the new key
  signs its own identity. When many runs are decided at once it may ask more
  than once.
- **Linux** uses `tpmrm0` in the system's `dev/` directory without another library. Your account needs
  the right to that device, on many systems by the group `tss`. The chip stores
  nothing: it gives the key out encrypted for itself, and Aeon keeps that in
  its folder `keys/`. The label in the list is the chip's own name for the key.
  Copied to another computer the file is of no use.
- **A TPM 1.2 under Linux** is not used. Its keys need ownership of the chip,
  the whole device for one program, and sessions that rest on SHA-1, all of
  that written by hand and tried on no chip.
- **After several wrong passphrases the chip locks itself**, often for hours,
  also for other programs that use it with a password. Keys of orchestrators
  and machines have none and go on.
- **When the chip was cleared or exchanged** its keys are gone for good.
  Nothing is signed then, and no other key takes its place by itself: the
  administrator uses the recovery key, others are retired and made again. So
  make a recovery key (`aeon identity recovery --file FILE`): a chip has no copy.
- **When Aeon is stopped while it makes a key**, the next one that is made
  deletes the one that was begun, and says so.

The machine's own key, which Aeon makes with the first run, stays a software
key: it signs every record while the ledger is locked, and a chip takes a good
part of a second for that. `aeon identity rotate machine --keep chip` moves it.

What the chip does not stop: a program under your account can still ask it for
a signature with a key that asks nobody, and can wait until you type your
passphrase. On Linux what Aeon makes of the passphrase goes to the chip as it
is, so that somebody who listens on the wires of a separate chip and also has
the key's file could use the key in this computer. The chip proves to nobody
else that a key is in it: `keeping` in a record is what the key says of itself.

## Whose key is this: lookup and keyrings

```sh
aeon identity lookup SHA256:V8ZQYu3d
aeon identity lookup --key FILE
aeon identity keyring attach FILE --name NAME
aeon identity keyring list
aeon identity keyring detach NAME
```

`lookup` says whose key a fingerprint is: first from the identities of the
ledger (kind, host, active or retired and why, who vouched), then from the
attached keyrings, each with its source, and how many records the key signed,
the first and the last. A part of a fingerprint needs at least 6 characters,
and every key that has it shows. Two names for one key, or one name for two
keys, are said. When nobody has a name for it, the exit code is 3.

A keyring is a file of public keys that you have already: SSH's
`allowed_signers`, or public key lines as in `authorized_keys`. `attach`
remembers where it is and its SHA-256, both in `keyrings.json` in the state
dir. Aeon reads the file when it needs a name, and says when it has changed
since or is gone; attach it again under the same name to take it as it is now.
A line without a key that Aeon can read is named by its number and skipped. A
file that holds a private key is refused, and nothing of it is shown. `detach`
forgets the file and leaves it alone. Both are records of the ledger, with the
name and the SHA-256, and without the path.

**An attached key is only a name for a fingerprint.** It signs nothing that
counts, decides nothing and vouches for nobody. Options in the file, such as
`cert-authority` or `namespaces`, show in the list and grant nothing. What
stands behind a key that has a name before it shows as `noted there`, in
quotes. What such a key signed reads `signed by NAME (keyring FILE), not an
identity here`, and `aeon ledger verify` counts it as it did without the
keyring. Only `aeon identity add` makes an identity. Anybody who can change the
file can change the names in it, so a name from a keyring is worth as much as
the file.

## Asking key servers and lists online

```sh
aeon identity source add github https://github.com/NAME.keys
aeon identity source add openpgp https://keys.openpgp.org
aeon identity source list
aeon identity source remove NAME
aeon identity lookup FINGERPRINT --online
aeon identity lookup FINGERPRINT --online --source github --save Ana
```

`lookup` can also ask at addresses that you set yourself. There is none from
the start, and setting one asks nobody. **Only `lookup --online` goes over the
network**, with one request to each address: no other command does it for a
key, nor the live view, nor `aeon ledger verify`. Before the first request it
says which addresses it asks, on stderr.

| Kind | What it is | What it learns |
| --- | --- | --- |
| `ssh` | a page with public key lines or `allowed_signers` lines | nothing of what you look for: Aeon fetches the whole page and compares here |
| `pgp` | a key server for PGP keys that speaks HKP over HTTPS | the fingerprint |

Both see the address of your computer, as every server does; Aeon does not say
which program asks. Without `--kind` an address with nothing behind the
server's name is a PGP server, and any other an SSH list. An SSH fingerprint
(`SHA256:...`) goes only to SSH lists, a PGP fingerprint (40 or 64 digits from
0 to 9 and A to F, with or without spaces) only to PGP servers; the answer says
who was not asked. A short PGP key ID can't be looked up, as two keys can have
the same.

Whose word an address is worth:

| Address | Who checks what |
| --- | --- |
| `https://github.com/NAME.keys`, `https://gitlab.com/NAME.keys` | whoever is signed in to that account put the keys there; nobody checks who that is |
| `https://keys.openpgp.org` | shows a user ID only after a mail to its address was answered; other keys come without one |
| `https://keyserver.ubuntu.com`, `https://pgp.mit.edu` | their pages name no check of who uploads a key, so take any name there as unchecked |

**No answer is believed.** Aeon computes the fingerprint of every key that came
and drops those you did not ask for. That the key is the one with this
fingerprint is certain then; whose it is, is not. So the name reads `found at
SOURCE, not checked`, and the user IDs of a PGP key are what anyone may have
written. Aeon reads the main key and the user IDs, of versions 4 and 6, and
checks no signature in it. The fingerprint of a subkey, which Git and GnuPG
often show, is not found; when a server answers it with the main key, Aeon says
which one that is. An SSH key of a kind that Aeon can't use, for example one in
a security key (`sk-ssh-ed25519@openssh.com`), is found, but can't be saved. A
key that was found grants nothing.

`--save NAME` keeps it under the name you give, with the address and the time,
in `found-keys` in Aeon's folder. That file is a
[keyring](#whose-key-is-this-lookup-and-keyrings) called `found`, with all that
is said above on keyrings: a name for a fingerprint and nothing more. Saving
the same key again replaces it. When the file was changed by something else,
Aeon does not write to it until you have attached it again; when it is gone,
Aeon begins a new one. Inside a run Aeon refuses to set or remove an address
and to save a key.

The exit code is 0 when the key is known here or was found, and with `--save`
only when it was saved. It is 3 when nobody has it, and 1 when nobody has it and
an address gave no answer, when there is no address to ask, and when `--save`
found a key that it can't keep. A PGP server says with a 404 that it has no such
key, and a server that is none says the same: look at the address when that
surprises you.

**Which addresses are allowed.** Only `https://`, with a server by its name, a
port and a path, and without a user, a password, `?` or `#`: an address is
stored and shown. An IP address and `localhost` are refused, as no list of keys
that others keep is there. A name may still lead into your own network, since a
company can have such a list, or to this computer: Aeon does not look where a
name leads. What limits the harm is that you set an address yourself, that its
server needs a valid certificate for that name, that Aeon fetches one page and
sends nothing with the request, and that it shows nothing of an answer but the
key you asked for, or the fingerprint of the main key that it belongs to.

The system's own `curl` fetches the page, in a process of its own. It reads no
config file, follows no redirect, and stops after ten seconds or one megabyte.
What your environment says to curl counts, such as a proxy (`HTTPS_PROXY`,
`ALL_PROXY`, `NO_PROXY`) or other certificates to trust (`CURL_CA_BUNDLE`,
`SSL_CERT_FILE`); Aeon never shows a proxy or its password. Other programs on
your computer can see the address while it runs, as in every list of processes.
Where the system has no curl, `--online` says so.

A fingerprint of a version 4 key is made with SHA-1. Nobody can make a second
key for one that exists, as far as is known, but somebody could make two keys
of their own that share one.

## Runs that do not count: `aeon strike`

`aeon strike RUN-ID... --reason TEXT [--fault setup|provider|record]` takes
runs out of every figure, for example after the machine ran out of disk space.
The ID may also be that of a benchmark attempt or of a whole pass
(`bench-...`, `rating-...`). `--fault` says what was wrong and is `record`, the
record itself, when left out. Nothing is deleted or rewritten: a strike is a
new record with who, when, why and whose fault, signed by who decided it, and
`aeon strike --undo RUN-ID...` adds another that takes it back. A run already
struck gets no second record, and an unknown ID is an error that writes
nothing.

For a batch, preview the matching runs and changes to figures first.

```sh
aeon strike --where --agent Codex --since 2026-12-01 --match "missing runtime" --reason "Wrong runtime" --fault setup
aeon strike --where --agent Codex --since 2026-12-01 --match "missing runtime" --reason "Wrong runtime" --fault setup --yes
aeon strike --list BATCH
aeon strike --undo BATCH
```

Give at least one condition. All must match. Agent names ignore case.
Model, effort, task and cause match exactly. Match searches the kept cause
line and output tails for literal text. Since and until include their bounds
and use the start time when available. Dates include the whole UTC day.
Use `--include-landed` to include landings. A preview shows the count and
first 20 IDs. Reasons must be 1 to 500 characters without controls. Aeon
blanks secrets before writing. Each batch opens by ID in the list.

In `aeon top`, press f on an agent or recorded run, or click its
row. Up and Down browse finished runs before typing. Left and Right
choose setup, provider or record. Type a reason and press Enter to save
or Esc to cancel. The same key offers to restore a dimmed run or review
a proposal. Left and Right switch between accepting and refusing it.

A program can send `aeon flag RID --reason TEXT --by NAME --evidence LINE --fix TEXT`
or use the same conditions with `--where`. It can also send
`aeon record event JSON` with event "flag", run_id, by, reason and optional
fault, evidence and fix. The MCP tools `flag_runs`, `strike_runs` and
`unstrike_runs` preview by default. Set dry_run to false to apply.
Use the sender's model or agent name for by. The CLI without by is for the
person of this account. Sender names are self-reported.

A proposal waits for the one who may decide. With the name of an orchestrator
whose key this account has, `aeon strike --by NAME` decides at once on the
runs that it created; on any other run it becomes a flag, and says why.
Use `aeon flag --list`, then `aeon flag --accept ID` or
`aeon flag --refuse ID`, with `--by NAME` for an orchestrator. Pending flags leave figures unchanged. Aeon offers
other failures with the same cause and line together. Later matches show
the known problem and fix in the live view and `aeon run --explain RID`.

Left out in the same way, without a strike:

- a run with a [cause](runs.md#why-a-run-failed) that is not the model's;
- a run whose `correction` record has a `failure_kind` that names the setup or
  the provider: `permission-stop`, `files-not-in-chat`, `stale-base`,
  `rate-limit`, `provider-error` or any `harness-...`, as long as nobody has an
  identity here: afterwards it is a decision without a signature;
- a benchmark attempt whose log says that its CLI was refused a tool or its
  options, also one from before Aeon kept causes.

`--undo` makes each of them count again. `aeon strike --list [--json]` shows
them all, and the runs whose records name no agent (`incomplete` in JSON).

Ratings, profiles, reports, costs per task, tuning and the benchmark reports
leave these runs out and say how many and why: `left_out` in JSON, `left out 2
runs: ...` in text, with who decided it. Without `left_out` nothing was. An agent with no other run
is `not measured`, never 0 %. The readings of a plan or an account that such a
run left still count, and a tuning level already given stays until the next
calibration.
