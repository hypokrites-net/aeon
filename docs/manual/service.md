# Aeon as a service

[Manual](README.md)

## Contents

- [What it is](#what-it-is): Aeon starts by itself, as you
- [The four commands](#the-four-commands)
- [systemd](#systemd)
- [OpenRC](#openrc)
- [Windows](#windows)
- [What the agents need: PATH and HOME](#what-the-agents-need-path-and-home)
- [A new version of Aeon](#a-new-version-of-aeon)

## What it is

[`aeon serve`](screen.md#in-the-background) keeps the live view ready without a
window, and `aeon top` shows it. `aeon service` hands `aeon serve` to what starts
services on your computer: systemd, OpenRC or Windows.

It always runs as you, the user whose agents it shows and starts, because the
agents are signed in as you. It never runs as root, as the system or with the
rights of an administrator: with those `aeon serve` refuses. "With the computer"
(`--system`) only says when it starts. It is still your account that it runs as.

Aeon asks for no rights and no password. Where only root or an administrator may
do something, it prints the commands for you to read and to carry out.

## The four commands

- `aeon service print` shows the files and the commands and changes nothing.
- `aeon service install` makes the service and starts it. Where that takes rights
  you do not have, it prints the commands instead, says that nothing is installed
  yet and ends with exit code 4. With `--dry-run` it only shows what it would do.
  If Aeon is in the background already, end it first with `aeon top --quit`: no
  service can begin beside it.
- `aeon service remove` takes away what `aeon service install` made, as long as it is
  as it was made. A file that you changed stays, and Aeon says so. `--dry-run`
  goes with it, too.
- `aeon service status` says in one line whether the service is installed, whether it
  runs and since when, and what started it.

With `--system` the first two are about a service that starts with the computer, as
you or as the account that `--user NAME` names. For another account Aeon has to be
where only root can change it, as in `/usr/local/bin`. `aeon service remove --system` and
`aeon service status --system` look at that one alone.

The files name your home folder, the folders of programs and the program itself.
Nothing of the shell that you install from gets into them: no key, no token and no
other variable. If `AEON_HISTORY_DIR` is set in your shell, the service does not
know of it. Name the folder in the [settings file](settings.md#the-settings-file-aeonrc)
instead, which holds for both.

## systemd

`aeon service install` writes `~/.config/systemd/user/aeon.service` and enables it
among your own services, without root. Such a service starts when you sign in and
ends when you sign out, and the runs that Aeon woke end with it then. To let it go on, and start with the computer, type this once:

```
loginctl enable-linger
```

`aeon service install --system` prints a unit for `/etc/systemd/system` with your
name in `User=`, and what root does with it. Most people do not need it: the
service of your own with `enable-linger` does the same without root.

- **After a fault** it is started again, after 5 seconds at first and later after up
  to 5 minutes. systemd before version 254 always waits 5 seconds. When you quit
  Aeon yourself it stays ended until the next start.
- **A stop** ends Aeon and no run: runs that Aeon woke go on. When the whole
  computer goes down, systemd ends what is left of your services soon after.
- **Locked in** it is not, and the unit says so. What keeps a service out of your
  files or away from `sudo` would hold for every agent that it starts.

`journalctl --user -u aeon` shows what it said.

## OpenRC

A service of the computer is the usual one here: `aeon service install --system`
prints two files and what root does with them. `/etc/init.d/aeon` is the script, and
`/etc/conf.d/aeon` has the settings, which are yours to change. `respawn_delay`,
`retry` and `error_log` count there, too, when you write them down. The script runs Aeon
under `supervise-daemon` as the account in `aeon_user`, and does not start when that
is root or nobody.

Newer versions of OpenRC have services of a user as well. Where yours has them,
`aeon service install` makes one in `~/.config/rc` without root. When it starts is
up to OpenRC, and its user guide says how that is set. Where yours has none,
Aeon says so and changes nothing.

- **Whenever it ends** it is started again, also when you quit it in `aeon top` or
  with `aeon top --quit`. To end it, use `rc-service aeon stop`.
- **A stop** ends Aeon and no run.
- What a service of the computer says is in `/var/log/aeon.log`.

## Windows

There are three ways, and one is enough.

**A service for each account that signs in.** `aeon service install` prints what an
administrator types once. Windows then gives every account that signs in a service
of its own, in its own session and with its own sign-ins, and no password is asked
or kept anywhere. Yours begins at your next sign-in.

- It ends when you sign out, and does not run before you sign in.
- It is for every account on the computer. If you share it, first put Aeon where only
  an administrator can change it, as the printed text says: otherwise others would
  run a program that you can change. Then start `aeon top` from there, too.

**A service with your account, before anybody signs in.** `aeon service install
--system` prints how it is made, and how you set the account in Windows' own window of
services. You type the password there. Aeon never sees it. Until you have set it, the
service has an account of Windows that may do next to nothing, and does not start by
itself.

- The account must not be an administrator. Windows gives a service all rights of its
  account, and Aeon does not serve with those.
- After a change of your password you have to type the new one in that window.
- It cannot begin while Aeon is in the background: `aeon top --quit` ends that first.
- It has no desktop: an agent that opens a window or a browser shows none.

**An entry at your sign-in.** `aeon service install --sign-in` needs no rights and
no administrator: Windows starts Aeon each time you sign in, from the next time on.
A window may show for a moment. After a fault nobody starts it again; `aeon top`
then starts the view itself.

`aeon service remove` takes the entry away at once and prints what an administrator
types to remove a service. Windows reads what stands between two `%` signs in a path as
the name of a variable, so Aeon refuses to install from such a folder.

## What the agents need: PATH and HOME

A service does not read the start files of your shell. What Aeon starts from it looks
for programs in these folders alone: the one that Aeon is in, `~/.local/bin`, `~/bin`,
`~/.cargo/bin`, `/usr/local/bin`, `/usr/bin`, `/bin` and `/opt/bin`. If the tool of an
agent is elsewhere, as with a version manager for Node, add its folder.

**systemd.** Leave the file as it is and type `systemctl --user edit aeon.service`
(for one of the computer `sudo systemctl edit aeon.service`). Write there, and name
every folder, as this line takes the place of the old one:

```
[Service]
Environment="PATH=/home/you/.nvm/versions/node/v24/bin:/home/you/.local/bin:/usr/local/bin:/usr/bin:/bin"
```

Then type `systemctl --user restart aeon.service`. In such a file `%%` stands for a
percent sign. What you write there stays when you install again, and when you remove
the service.

**OpenRC.** Change `aeon_path` and `aeon_home` in `/etc/conf.d/aeon`, or in
`~/.config/rc/conf.d/aeon` for a service of your own, and restart the service. It is a
file of the shell, so keep the quotes. It stays when you install again.

**Windows.** The service has the variables of your account. Change `Path` in "Edit
environment variables for your account", then sign out and in again. Restart a service
that begins before the sign-in in the window of services.

## A new version of Aeon

The service goes on with the program that it started. After you have put a new one in
its place, start it anew: `systemctl --user restart aeon.service`, `rc-service aeon
restart`, or on Windows sign out and in again, and for a service that begins before the
sign-in use the window of services. Until then `aeon top` says that `aeon serve` is
another version, and shows its own view.

If Aeon moves to another folder, install the service again from there: that restarts
it. On Windows remove the old one first.
