// SPDX-License-Identifier: BSD-3-Clause
//! What systemd and OpenRC have in common: whose service it is, the files and
//! commands of a plan, and how a plan is printed, carried out and taken back.
use super::{Ask, BY_HAND, Told, Verb, Whose, openrc, plain, systemd, whose};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ends the text of a file in what is printed for a shell.
const END: &str = "AEON-END";
/// How long a command of a service manager may take: a stop has its time.
const LIMIT: Duration = Duration::from_secs(90);
/// How the line on a service that runs begins.
const RUNS: &str = "installed and running";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Account {
    pub name: String,
    pub home: String,
    pub root: bool,
}

/// This computer as the service managers see it. All paths but `disk` are as
/// Linux writes them.
pub(super) struct Here {
    /// Where the root of the files is.
    pub disk: PathBuf,
    pub me: Account,
    /// The user's folder of settings.
    pub config: String,
    /// The folder of what runs for the user, where there is one.
    pub runtime: Option<String>,
    /// Where the programs of the service managers are looked for.
    pub search: Vec<PathBuf>,
    pub program: String,
    /// A variable of this shell names the state dir.
    pub elsewhere: bool,
    /// A view that a window started is in the background: no service of this
    /// account can begin until it ends.
    pub background: bool,
    /// How long a service has to show that it stays.
    pub wait: Duration,
}

fn text(what: &str, path: PathBuf) -> io::Result<String> {
    let path = path.into_os_string().into_string();
    path.map_err(|_| io::Error::other(format!("{what} is no text in UTF-8")))
}

impl Here {
    #[cfg(not(windows))]
    pub fn now() -> io::Result<Self> {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let folder = |name: &str| set(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let accounts = fs::read_to_string("/etc/passwd").unwrap_or_default();
        #[cfg(target_os = "linux")]
        let id = crate::rights::Ids::effective(&crate::rights::System);
        #[cfg(not(target_os = "linux"))]
        let id = crate::rights::owner_of(&std::env::home_dir().unwrap_or_default())?.0;
        let mut me = account(&accounts, |_, uid| uid == id).unwrap_or_default();
        me.root = id == 0;
        if me.name.is_empty() {
            let name = set("USER").or_else(|| set("LOGNAME"));
            let name = name.and_then(|name| name.into_string().ok());
            me.name = name.ok_or_else(|| io::Error::other("this account has no name"))?;
        }
        if let Some(home) = std::env::home_dir().filter(|home| home.is_absolute()) {
            me.home = text("the home folder", home)?;
        }
        let config = folder("XDG_CONFIG_HOME").map(|dir| text("XDG_CONFIG_HOME", dir));
        let config = config.transpose()?;
        let path = set("PATH").unwrap_or_default();
        let mut search: Vec<_> = std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .collect();
        // Not on every user's path, and OpenRC lives there.
        search.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        Ok(Self {
            disk: "/".into(),
            config: config.unwrap_or_else(|| format!("{}/.config", me.home)),
            me,
            runtime: folder("XDG_RUNTIME_DIR").and_then(|dir| text("", dir).ok()),
            search,
            program: text("the path of this program", std::env::current_exe()?)?,
            elsewhere: set("AEON_HISTORY_DIR").is_some(),
            background: crate::history::storage::state_dir()
                .is_ok_and(|state| crate::resident::in_the_way(&state)),
            wait: Duration::from_millis(1500),
        })
    }

    /// Where a path of this computer is on the disk.
    pub fn at(&self, path: &str) -> PathBuf {
        self.disk.join(path.trim_start_matches('/'))
    }

    fn found(&self, program: &str) -> Option<PathBuf> {
        let mut all = self.search.iter().map(|dir| dir.join(program));
        all.find(|file| file.is_file())
    }

    /// What a command prints, and whether it went well.
    pub fn hear(&self, words: &[&str]) -> io::Result<(bool, String)> {
        let program = self.found(words[0]);
        let program =
            program.ok_or_else(|| io::Error::other(format!("{} is not found", words[0])))?;
        let mut command = crate::quiet::command(program);
        command
            .args(&words[1..])
            .stderr(std::process::Stdio::piped());
        let out = crate::quiet::output(&mut command, Vec::new(), LIMIT, 1 << 20);
        let out = out.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", words.join(" "))))?;
        let all = [out.stdout, out.stderr].concat();
        let said = String::from_utf8_lossy(&all).trim().to_owned();
        Ok((out.status.success(), said))
    }

    /// The same where only a good end will do.
    fn run(&self, words: &[&str]) -> io::Result<()> {
        match self.hear(words)? {
            (true, _) => Ok(()),
            (false, said) => Err(io::Error::other(format!("{}: {said}", words.join(" ")))),
        }
    }

    /// The account of the service, which is never root.
    fn account(&self, ask: &Ask) -> io::Result<Account> {
        let found = match &ask.user {
            Some(name) if *name != self.me.name => {
                let accounts = fs::read_to_string(self.at("/etc/passwd")).unwrap_or_default();
                account(&accounts, |known, _| known == name)
                    .ok_or_else(|| io::Error::other(format!("no account {name} in /etc/passwd")))?
            }
            _ => self.me.clone(),
        };
        // Root may ask how the service of the computer is taken away.
        // The name may be from the shell, where /etc/passwd has none.
        if (found.root || found.name == "root") && !(ask.system && ask.verb == Verb::Remove) {
            return Err(io::Error::other(match ask.system {
                true => {
                    "Aeon never runs as root: name the account whose agents it shows with --user NAME"
                }
                false => {
                    "Aeon never runs as root: start this as the account whose agents it shows, without sudo"
                }
            }));
        }
        Ok(found)
    }
}

impl Default for Account {
    fn default() -> Self {
        Self {
            name: String::new(),
            home: "/".into(),
            root: false,
        }
    }
}

/// An account of /etc/passwd.
fn account(accounts: &str, is: impl Fn(&str, u32) -> bool) -> Option<Account> {
    accounts.lines().find_map(|line| {
        let fields: Vec<_> = line.split(':').collect();
        let [name, _, id, _, _, home, ..] = fields[..] else {
            return None;
        };
        let id = id.parse().ok()?;
        is(name, id).then(|| Account {
            name: name.into(),
            home: home.into(),
            root: id == 0,
        })
    })
}

/// Where the service looks for the programs of the agents: the user's own
/// folders and those of the system, not the path of the shell that asks.
pub(super) fn path(program: &str, home: &str) -> String {
    let own = program.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut dirs = vec![own.to_owned()];
    dirs.extend([".local/bin", "bin", ".cargo/bin"].map(|dir| format!("{home}/{dir}")));
    dirs.extend(["/usr/local/bin", "/usr/bin", "/bin", "/opt/bin"].map(str::to_owned));
    let mut path: Vec<String> = Vec::new();
    for dir in dirs {
        // A colon stands between two folders and can be in none.
        if !dir.is_empty() && !dir.contains(':') && !path.contains(&dir) {
            path.push(dir);
        }
    }
    path.join(":")
}

/// A word for a shell, whatever is in it.
pub(super) fn quoted(word: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || "-_./=:@".contains(c);
    match !word.is_empty() && word.chars().all(bare) {
        true => word.into(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

pub(super) struct File {
    pub path: String,
    pub text: String,
    /// It is run, so it may be.
    pub program: bool,
    /// It is there to be changed: one that was is kept.
    pub settings: bool,
}

/// What makes a service, and what takes it away.
pub(super) struct Plan {
    /// Only root may do it.
    pub root: bool,
    /// Folders without a file of ours.
    pub folders: Vec<String>,
    /// The first one is the service itself.
    pub files: Vec<File>,
    pub begin: Vec<Vec<&'static str>>,
    /// After those, when another one was there and may run.
    pub again: Vec<&'static str>,
    /// Before its files go, and after.
    pub end: Vec<Vec<&'static str>>,
    pub after: Vec<Vec<&'static str>>,
    /// What to know, a line each.
    pub notes: Vec<String>,
}

pub(super) enum Manager {
    Systemd,
    OpenRc,
}

impl Manager {
    pub fn of(here: &Here) -> io::Result<Self> {
        if here.at("/run/systemd/system").is_dir() {
            Ok(Self::Systemd)
        } else if here.at("/run/openrc").is_dir() {
            Ok(Self::OpenRc)
        } else {
            Err(io::Error::other(
                "neither systemd nor OpenRC runs this computer: have what does start `aeon serve` as you",
            ))
        }
    }

    fn status(&self, here: &Here, system: bool) -> io::Result<Option<String>> {
        match self {
            Self::Systemd => systemd::status(here, system),
            Self::OpenRc => openrc::status(here, system),
        }
    }
}

pub(super) fn carry_out(ask: &Ask, here: &Here) -> io::Result<Told> {
    let manager = Manager::of(here)?;
    if ask.verb == Verb::Status {
        // The user's own first, as `aeon service install` makes that one.
        for system in [false, true] {
            if (system || !ask.system)
                && let Some(said) = manager.status(here, system)?
            {
                return Ok((said + "\n", None, 0));
            }
        }
        return Ok(("not installed\n".into(), None, 0));
    }
    let mut own = here.account(ask)?;
    for (what, text) in [
        ("the name of the account", &own.name),
        ("the home folder", &own.home),
        ("the path of this program", &here.program),
        ("the folder of settings", &here.config),
    ] {
        plain(what, text)?;
    }
    let within = |home: &str| {
        let rest = here.program.strip_prefix(home.trim_end_matches('/'));
        home.len() > 1 && rest.is_some_and(|rest| rest.starts_with('/'))
    };
    let others = own.name != here.me.name && within(&here.me.home) && !within(&own.home);
    if others && ask.verb != Verb::Remove {
        return Err(io::Error::other(format!(
            "{} would run a program that {} can change: first put Aeon where only root can, as in /usr/local/bin, and start this from there",
            own.name, here.me.name
        )));
    }
    if own.home.len() > 1 {
        own.home.truncate(own.home.trim_end_matches('/').len());
    }
    let mut plan = match &manager {
        Manager::Systemd => systemd::plan(here, &own, ask.system),
        Manager::OpenRc => openrc::plan(here, &own, ask.system)?,
    };
    if here.elsewhere {
        plan.notes.push(
            "AEON_HISTORY_DIR of this shell is not the service's: name the folder in the settings file, which holds for both".into(),
        );
    }
    match ask.verb {
        Verb::Print => {
            let mut said = Vec::new();
            for file in &plan.files {
                if let Whose::Changed | Whose::Others = read(here, file)? {
                    said.push(format!(
                        "{} is there and not as `aeon service` made it: look at it before you replace it",
                        file.path
                    ));
                }
            }
            let files: Vec<_> = plan.files.iter().collect();
            Ok((script(&plan, &files, &said, false), None, 0))
        }
        Verb::Remove => remove(&plan, here, ask.dry_run),
        _ => {
            let background = here.background && own.name == here.me.name;
            install(&plan, &manager, here, ask.dry_run, background)
        }
    }
}

fn read(here: &Here, file: &File) -> io::Result<Whose> {
    let path = here.at(&file.path);
    match fs::read(&path) {
        Ok(bytes) => Ok(whose(Some(&String::from_utf8_lossy(&bytes)))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(whose(None)),
        Err(e) => Err(crate::files::at(&path, e)),
    }
}

/// The first lines of what is printed for a shell.
fn head(plan: &Plan) -> &'static str {
    match plan.root {
        true => "# In a shell of root:\n",
        false => "# In a shell of your own:\n",
    }
}

fn line(words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| quoted(word)).collect();
    words.join(" ") + "\n"
}

/// The files and the commands, to be pasted into a shell. `first`: what to know
/// before. `again`: another one may run.
fn script(plan: &Plan, files: &[&File], first: &[String], again: bool) -> String {
    let mut out = String::from(head(plan));
    for note in first {
        out += &format!("# {note}\n");
    }
    for folder in &plan.folders {
        out += &line(&["mkdir", "-p", folder]);
    }
    for file in files {
        if let Some((dir, _)) = file.path.rsplit_once('/').filter(|_| !plan.root) {
            out += &line(&["mkdir", "-p", dir]);
        }
        out += &format!("cat > {} <<'{END}'\n", quoted(&file.path));
        out += &file.text;
        out += &format!("{END}\n");
        let mode = if file.program { "755" } else { "644" };
        out += &line(&["chmod", mode, &file.path]);
    }
    for words in plan.begin.iter().chain(again.then_some(&plan.again)) {
        out += &line(words);
    }
    for note in &plan.notes {
        out += &format!("# {note}\n");
    }
    out
}

const BACKGROUND: &str = "Aeon runs in the background already, and no service can begin beside it: `aeon top --quit` ends it";

/// `background`: a view of the account of the service is in its way.
fn install(
    plan: &Plan,
    manager: &Manager,
    here: &Here,
    dry_run: bool,
    background: bool,
) -> io::Result<Told> {
    let (mut files, mut said) = (Vec::new(), Vec::new());
    let mut again = false;
    for file in &plan.files {
        match read(here, file)? {
            Whose::Nobodys => files.push(file),
            Whose::Ours => {
                again |= fs::read(here.at(&file.path))? != file.text.as_bytes();
                files.push(file);
            }
            Whose::Changed | Whose::Others if file.settings => {
                said.push(format!("{} is kept as you have it", file.path));
            }
            Whose::Changed => {
                return Err(io::Error::other(format!(
                    "{} was changed since `aeon service` made it: nothing is done. Take it away yourself first",
                    file.path
                )));
            }
            Whose::Others => {
                return Err(io::Error::other(format!(
                    "{} is there and not from `aeon service`: nothing is done",
                    file.path
                )));
            }
        }
    }
    if plan.root || dry_run {
        let why = match dry_run {
            true => "nothing is done: this is what it would be",
            false => "nothing is installed yet: only root may do this",
        };
        said.insert(0, why.into());
        if background {
            said.push(BACKGROUND.into());
        }
        let code = if dry_run { 0 } else { BY_HAND };
        let out = script(plan, &files, &[], again);
        return Ok((out, Some(said.join("\n")), code));
    }
    if background {
        return Err(io::Error::other(format!("{BACKGROUND}. Nothing is done")));
    }
    for folder in &plan.folders {
        fs::create_dir_all(here.at(folder))?;
    }
    for file in files {
        write(&here.at(&file.path), file)?;
    }
    let written = |why: String| {
        io::Error::other(format!(
            "{why}\n{} is written; `aeon service remove` takes it away",
            plan.files[0].path
        ))
    };
    for words in plan.begin.iter().chain(again.then_some(&plan.again)) {
        here.run(words).map_err(|e| written(e.to_string()))?;
    }
    // A program that ends at once was started all the same.
    std::thread::sleep(here.wait);
    let status = manager.status(here, false)?;
    let status = status.unwrap_or_else(|| "the service is not found".into());
    if !status.starts_with(RUNS) {
        return Err(written(format!(
            "the service does not stay: {status}. `aeon serve` in a terminal says why"
        )));
    }
    let mut out = format!("made {}\n{status}\n", plan.files[0].path);
    for note in &plan.notes {
        out += &format!("{note}\n");
    }
    Ok((out, (!said.is_empty()).then(|| said.join("\n")), 0))
}

fn write(path: &Path, file: &File) -> io::Result<()> {
    crate::files::replace_with(path, |new| {
        use std::io::Write;
        new.write_all(file.text.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if file.program { 0o755 } else { 0o644 };
            new.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    })
}

/// Take away what is as it was made. The service itself decides: one that was
/// changed stays, and goes on.
fn remove(plan: &Plan, here: &Here, dry_run: bool) -> io::Result<Told> {
    let (mut ours, mut said) = (Vec::new(), Vec::new());
    let mut there = false;
    for (i, file) in plan.files.iter().enumerate() {
        let whose = read(here, file)?;
        match whose {
            Whose::Nobodys => {}
            Whose::Ours => {
                there |= i == 0;
                ours.push(file.path.as_str());
            }
            _ if i == 0 => {
                let why = match whose {
                    Whose::Changed => "was changed since `aeon service` made it",
                    _ => "is not from `aeon service`",
                };
                return Err(io::Error::other(format!(
                    "{} {why}: nothing is taken away",
                    file.path
                )));
            }
            _ => said.push(format!("{} was changed by you and stays", file.path)),
        }
    }
    if ours.is_empty() {
        said.insert(0, "not installed".into());
        return Ok((said.join("\n") + "\n", None, 0));
    }
    let commands = |all: &[Vec<&'static str>]| match there {
        true => all.to_vec(),
        false => Vec::new(),
    };
    let (end, after) = (commands(&plan.end), commands(&plan.after));
    if plan.root || dry_run {
        let mut out = String::from(head(plan));
        out.extend(end.iter().map(|words| line(words)));
        out.extend(ours.iter().map(|path| line(&["rm", path])));
        out.extend(after.iter().map(|words| line(words)));
        let why = match dry_run {
            true => "nothing is done: this is what it would be",
            false => "nothing is taken away yet: only root may do this",
        };
        said.insert(0, why.into());
        let code = if dry_run { 0 } else { BY_HAND };
        return Ok((out, Some(said.join("\n")), code));
    }
    for (i, words) in end.iter().enumerate() {
        match here.run(words) {
            // The first one stops it.
            Err(e) if i == 0 => return Err(e),
            Err(e) => said.push(e.to_string()),
            Ok(()) => {}
        }
    }
    for path in &ours {
        let path = here.at(path);
        fs::remove_file(&path).map_err(|e| crate::files::at(&path, e))?;
    }
    for words in &after {
        here.run(words)?;
    }
    let mut out: String = ours
        .iter()
        .map(|path| format!("removed {path}\n"))
        .collect();
    out.extend(said.iter().map(|line| format!("{line}\n")));
    Ok((out, None, 0))
}
