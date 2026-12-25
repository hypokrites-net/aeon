// SPDX-License-Identifier: BSD-3-Clause
//! Dispatch requests over liminal-net. Aeon serves the node `aeon-dispatch`
//! in the `aeon` scope; a request object
//! `{"kind": "aeon-dispatch", "task": "TASK::PROJECT", "cli": "codex",
//! "args": [...], "brief": "tasks/briefs/T1.md", "base": "main"}` goes to the
//! method `dispatch`. Only who can read the user's key folder can reach the
//! node, and that is what keeps other users out: nothing a request says of its
//! sender is asked for. The sender's pid is the transport's. Each request goes
//! through [`admit_dispatch`], every decision is written to the audit file, and
//! an admitted one starts `aeon run --a2a` the way `aeon run` and MCP
//! `dispatch` do.
use super::Installed;
use crate::protocol::bus::scope;
use liminal_net::node::scope_text;
use liminal_net::{Call, Hillock, Interface, Map, Node, NodeConfig, NodeError, Target};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The node dispatch requests go to.
pub const NODE: &str = "aeon-dispatch";
/// The request object's kind.
pub const KIND: &str = "aeon-dispatch";

/// A dispatch request over liminal-net (`aeon-dispatch`).
#[derive(Clone, Debug, PartialEq)]
pub struct DispatchRequest {
    pub task: String,
    pub cli: String,
    pub args: Vec<String>,
    pub sender_pid: u32,
    /// The task's brief, a path relative to the project folder.
    pub brief: String,
    /// The branch the task starts from.
    pub base: String,
}

/// What the node can see of the project folder: whether a brief (a path
/// already checked to stay inside the tree) is a file there, and whether a
/// branch exists.
pub struct Tree<'a> {
    pub brief: &'a dyn Fn(&str) -> bool,
    pub base: &'a dyn Fn(&str) -> bool,
}

/// Whether `brief` is a relative path that stays inside the tree: no root,
/// prefix or drive, no `..`, forward or back slashes alike.
pub fn brief_inside(brief: &str) -> bool {
    !brief.is_empty()
        && !brief.starts_with(['/', '\\'])
        && !brief.contains(':')
        && brief.split(['/', '\\']).all(|c| !c.is_empty() && c != "..")
}

/// Whether `base` is a plain branch name (no option, no range, no ref
/// syntax git would read as something else).
pub fn base_plain(base: &str) -> bool {
    !base.is_empty()
        && !base.starts_with(['-', '/'])
        && !base.ends_with(['/', '.'])
        && !base.contains("..")
        && !base.contains("@{")
        && !base.ends_with(".lock")
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./+".contains(c))
}

/// Not from inside a run's tree; the CLI must be one the scan found; the brief must be a file inside the
/// project folder and the base an existing branch. Every decision is audited.
pub fn admit_dispatch(
    req: &DispatchRequest,
    inside: impl Fn(u32) -> bool,
    installed: &[Installed],
    tree: &Tree<'_>,
    audit: &mut dyn FnMut(&DispatchRequest, &Result<(), String>),
) -> Result<(), String> {
    let decision = if inside(req.sender_pid) {
        Err("refused: sender inside the run's tree".to_owned())
    } else if !req.task.contains("::") {
        Err("refused: task is not TASK::PROJECT".to_owned())
    } else if !installed.iter().any(|i| i.cli == req.cli) {
        Err(format!("refused: {} is not an installed CLI", req.cli))
    } else if !brief_inside(&req.brief) {
        Err("refused: brief outside the project folder".to_owned())
    } else if !(tree.brief)(&req.brief) {
        Err("refused: brief missing".to_owned())
    } else if !base_plain(&req.base) {
        Err("refused: base is not a branch name".to_owned())
    } else if !(tree.base)(&req.base) {
        Err("refused: base branch missing".to_owned())
    } else {
        Ok(())
    };
    audit(req, &decision);
    decision
}

/// The audit line for a dispatch decision (no arguments are logged beyond
/// the CLI and task).
pub fn audit_line(req: &DispatchRequest, decision: &Result<(), String>, at: &str) -> String {
    let v = json!({"at": at, "kind": "aeon-dispatch", "task": req.task, "cli": req.cli,
        "brief": req.brief, "base": req.base,
        "sender_pid": req.sender_pid,
        "decision": match decision { Ok(()) => "admitted".to_owned(), Err(e) => e.clone() }});
    crate::canonical::to_string(&v).unwrap_or_default()
}

/// Whether `pid` descends from one of `roots` (a run's tree), walking
/// parents at most 64 steps (a cycle or a reused pid ends the walk).
pub fn descends(pid: u32, parent: impl Fn(u32) -> Option<u32>, roots: &[u32]) -> bool {
    let mut at = pid;
    for _ in 0..64 {
        if roots.contains(&at) {
            return true;
        }
        match parent(at) {
            Some(p) if p != at && p != 0 => at = p,
            _ => return false,
        }
    }
    false
}

/// A dispatch request from its object; `pid` is the sender's, from the
/// transport.
pub fn request(v: &Value, pid: u32) -> Result<DispatchRequest, String> {
    let o = v.as_object().ok_or("aeon-dispatch: expected an object")?;
    if o.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err("aeon-dispatch: kind must be aeon-dispatch".into());
    }
    let s = |k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(format!("aeon-dispatch: {k} is required"))
    };
    let args = match o.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| x.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or("aeon-dispatch: args must be strings")?,
        Some(_) => return Err("aeon-dispatch: args must be an array".into()),
    };
    Ok(DispatchRequest {
        task: s("task")?,
        cli: s("cli")?,
        args,
        sender_pid: pid,
        brief: s("brief")?,
        base: s("base")?,
    })
}

/// The user Aeon runs as.
pub fn me() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default()
}

/// Appends one line to the audit file.
pub fn audit(file: &Path, line: &str) -> io::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(f, "{line}")
}

/// The audit file under ROOT.
pub fn audit_file(root: &Path) -> PathBuf {
    root.join("logs").join("dispatch-audit.jsonl")
}

/// Starts the run for an admitted request: the installed CLI's own path,
/// then the request's arguments, as `aeon run --a2a` under ROOT.
pub fn start_run(root: &Path, req: &DispatchRequest, cli: &Installed) -> Result<Value, String> {
    crate::mcp::protocol::dispatch(root, &run_args(req, cli))
}

/// The `dispatch` arguments for an admitted request: the command, the agent
/// of the CLI the sender named (`liminal.agent`), and the
/// brief (`liminal.brief`) and base (`aeon.base`, outside the closed `liminal.*` set) in the task's metadata for the run to read.
pub fn run_args(req: &DispatchRequest, cli: &Installed) -> serde_json::Map<String, Value> {
    let mut command = vec![Value::String(cli.path.clone())];
    command.extend(req.args.iter().cloned().map(Value::String));
    let agent = super::CLIS
        .iter()
        .find(|c| c.name == req.cli)
        .map_or(req.cli.as_str(), |c| c.agent);
    let args = json!({"task": {"id": req.task, "metadata": {
        "liminal.agent": agent,
        "liminal.brief": req.brief, "aeon.base": req.base}}, "command": command});
    let Value::Object(args) = args else {
        unreachable!()
    };
    args
}

/// Whether the brief (already checked to stay inside) is a file under ROOT.
pub fn brief_in(root: &Path, brief: &str) -> bool {
    root.join(brief).is_file()
}

/// Whether ROOT's repository has the branch `base` (`git rev-parse`).
pub fn base_in(root: &Path, base: &str) -> bool {
    let name = format!("refs/heads/{base}");
    let args = ["rev-parse", "--verify", "--quiet", &name];
    crate::git::text(root, &args, crate::git::SHORT).is_some()
}

type Inside = Box<dyn Fn(u32) -> bool + Send + Sync>;
type List = Box<dyn Fn() -> Vec<Installed> + Send + Sync>;
type Start = Box<dyn Fn(&DispatchRequest, &Installed) -> Result<Value, String> + Send + Sync>;
type Exists = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// What the node does with each request.
pub struct Dispatcher {
    pub audit: PathBuf,
    pub inside: Inside,
    pub installed: List,
    /// Whether a brief is a file in the project folder.
    pub brief: Exists,
    /// Whether a base branch exists.
    pub base: Exists,
    pub start: Start,
}

impl Dispatcher {
    /// Admit, audit, start. The answer is the started run, or the refusal.
    pub fn handle(&self, v: &Value, pid: u32) -> Result<Value, String> {
        let at = crate::clock::seconds(crate::clock::now());
        let req = match request(v, pid) {
            Ok(r) => r,
            Err(e) => {
                let line = json!({"at": at, "kind": KIND, "sender_pid": pid, "decision": e});
                let _ = audit(
                    &self.audit,
                    &crate::canonical::to_string(&line).unwrap_or_default(),
                );
                return Err(e);
            }
        };
        let installed = (self.installed)();
        let mut write = |r: &DispatchRequest, d: &Result<(), String>| {
            let _ = audit(&self.audit, &audit_line(r, d, &at));
        };
        let tree = Tree {
            brief: &*self.brief,
            base: &*self.base,
        };
        admit_dispatch(&req, &self.inside, &installed, &tree, &mut write)?;
        let cli = installed
            .iter()
            .find(|i| i.cli == req.cli)
            .ok_or("refused: CLI gone")?;
        (self.start)(&req, cli)
    }
}

impl Hillock for Dispatcher {
    fn interface(&self) -> Interface {
        Interface::new("aeon.Dispatch").method("dispatch", &[("request", "map")], "map")
    }

    fn request(
        &self,
        call: &Call<'_>,
        method: &str,
        args: Vec<Value>,
        _: Map,
    ) -> Result<Value, NodeError> {
        if method != "dispatch" {
            return Err(NodeError::new("NotInInterface", method));
        }
        let v = args.into_iter().next().unwrap_or(Value::Null);
        self.handle(&v, call.peer.pid)
            .map_err(|e| NodeError::new("Refused", &e))
    }
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name(NODE)
        .enable_all()
        .build()
}

/// The `aeon-dispatch` node while it lives.
pub struct Server {
    _runtime: tokio::runtime::Runtime,
    node: Node,
}

impl Server {
    /// The user's folder and key (LIMINAL_IPC_DIR).
    pub fn from_env(d: Dispatcher) -> io::Result<Server> {
        let ipc = liminal_net::key::ipc_dir();
        Server::serve(NodeConfig::from_env(NODE, "aeon", scope(&ipc))?, d)
    }

    /// Serve with this config (its name is replaced).
    pub fn serve(mut config: NodeConfig, d: Dispatcher) -> io::Result<Server> {
        config.name = NODE.into();
        let forever = Duration::from_secs(60 * 60 * 24 * 365);
        config.timing.start_wait = forever;
        config.timing.grace = forever;
        let runtime = runtime()?;
        let node = Node::new(config, Arc::new(d));
        let serving = runtime.spawn({
            let node = node.clone();
            async move { node.serve().await }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !node.is_listening() {
            if serving.is_finished() {
                let why = runtime.block_on(serving).unwrap_or_else(|e| e.to_string());
                return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
            }
            if Instant::now() >= deadline {
                node.stop("never bound");
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "aeon-dispatch did not bind",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(Server {
            _runtime: runtime,
            node,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.node.stop("dispatch closed");
    }
}

/// Sends a request object to `aeon-dispatch` from a node with this config.
pub fn send(config: NodeConfig, request: &Value) -> io::Result<Value> {
    let to = Target::new(NODE, scope_text(&config.scope));
    let rt = runtime()?;
    let node = Node::new(config, Arc::new(Client));
    let answer = rt.block_on(async {
        let remote = node.reach(&to, None).await?;
        remote
            .request("dispatch", vec![request.clone()], Map::new())
            .await
    });
    node.stop("sent");
    answer.map_err(|e| io::Error::other(e.to_string()))
}

struct Client;

impl Hillock for Client {
    fn interface(&self) -> Interface {
        Interface::new("aeon.DispatchClient")
    }

    fn request(
        &self,
        _: &Call<'_>,
        method: &str,
        _: Vec<Value>,
        _: Map,
    ) -> Result<Value, NodeError> {
        Err(NodeError::new("NotInInterface", method))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::bus::testing::Scratch;
    use std::sync::Mutex;

    type Started = Arc<Mutex<Vec<(String, String, Vec<String>, String, String)>>>;

    fn codex() -> Installed {
        Installed {
            cli: "codex".into(),
            path: "/bin/codex".into(),
            version: None,
            provider: "openai".into(),
            probe: String::new(),
            first_seen: String::new(),
            last_seen: String::new(),
            ..Installed::default()
        }
    }

    fn dispatcher(audit: PathBuf, started: Started, inside: bool) -> Dispatcher {
        Dispatcher {
            audit,
            inside: Box::new(move |_| inside),
            installed: Box::new(|| vec![codex()]),
            brief: Box::new(|b| b == "tasks/briefs/T1.md"),
            base: Box::new(|b| b == "main"),
            start: Box::new(move |r, c| {
                started.lock().unwrap().push((
                    r.task.clone(),
                    c.path.clone(),
                    r.args.clone(),
                    r.brief.clone(),
                    r.base.clone(),
                ));
                Ok(json!({"runId": "r1"}))
            }),
        }
    }

    fn obj(cli: &str) -> Value {
        json!({"kind": KIND, "task": "T1::Aeon", "cli": cli, "args": ["exec", "x"],
            "brief": "tasks/briefs/T1.md", "base": "main"})
    }

    #[test]
    fn request_objects_parse_with_the_transport_pid() {
        let r = request(&obj("codex"), 42).unwrap();
        assert_eq!(r.sender_pid, 42);
        assert_eq!(r.args, ["exec", "x"]);
        assert_eq!(
            (r.brief.as_str(), r.base.as_str()),
            ("tasks/briefs/T1.md", "main")
        );
        let mut no_brief = obj("codex");
        no_brief.as_object_mut().unwrap().remove("brief");
        assert!(
            request(&no_brief, 1)
                .unwrap_err()
                .contains("brief is required")
        );
        let mut no_base = obj("codex");
        no_base.as_object_mut().unwrap().remove("base");
        assert!(
            request(&no_base, 1)
                .unwrap_err()
                .contains("base is required")
        );
        assert!(request(&json!({"kind": "other"}), 1).is_err());
        assert!(
            request(
                &json!({"kind": KIND, "task": "T::P", "cli": "c", "brief": "b", "base": "main", "args": [1]}),
                1
            )
            .is_err()
        );
        assert!(request(&json!({"kind": KIND, "task": "T::P", "cli": "c"}), 1).is_err());
    }

    #[test]
    fn dispatch_over_liminal_net_admits_refuses_and_audits() {
        let scratch = Scratch::new();
        let log = scratch.0.join("logs/dispatch-audit.jsonl");
        let started = Arc::new(Mutex::new(Vec::new()));
        let server = Server::serve(
            scratch.config("x"),
            dispatcher(log.clone(), started.clone(), false),
        )
        .unwrap();
        let ok = send(scratch.config("aeon-dispatch-c1"), &obj("codex")).unwrap();
        assert_eq!(ok["runId"], "r1");
        assert_eq!(
            *started.lock().unwrap(),
            [(
                "T1::Aeon".to_owned(),
                "/bin/codex".to_owned(),
                vec!["exec".to_owned(), "x".to_owned()],
                "tasks/briefs/T1.md".to_owned(),
                "main".to_owned()
            )]
        );
        assert!(send(scratch.config("aeon-dispatch-c3"), &obj("grok")).is_err());
        assert!(send(scratch.config("aeon-dispatch-c4"), &json!({"kind": "x"})).is_err());
        let mut outside = obj("codex");
        outside["brief"] = json!("../T1.md");
        assert!(send(scratch.config("aeon-dispatch-c5"), &outside).is_err());
        let mut no_branch = obj("codex");
        no_branch["base"] = json!("gone");
        assert!(send(scratch.config("aeon-dispatch-c6"), &no_branch).is_err());
        assert_eq!(started.lock().unwrap().len(), 1, "refusals start nothing");
        drop(server);
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{text}");
        assert!(lines[3].contains("brief outside the project folder"));
        assert!(lines[4].contains("base branch missing"));
        assert!(lines[0].contains("admitted"));
        assert!(lines[1].contains("not an installed CLI"));
        assert!(lines[2].contains("kind must be"));
        let pid = std::process::id().to_string();
        assert!(
            lines[0].contains(&format!("\"sender_pid\":{pid}")),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn the_run_gets_the_brief_and_base() {
        let r = request(&obj("codex"), 1).unwrap();
        let a = run_args(&r, &codex());
        let m = &a["task"]["metadata"];
        assert_eq!(m["liminal.brief"], "tasks/briefs/T1.md");
        assert_eq!(m["aeon.base"], "main");
        assert_eq!(a["command"], json!(["/bin/codex", "exec", "x"]));
        let mut b = r.clone();
        b.task = "T1::Xiu".into();
        let task = crate::protocol::a2a::Task::from_value(&run_args(&b, &codex())["task"]).unwrap();
        assert_eq!(task.metadata["liminal.brief"], "tasks/briefs/T1.md");
        assert_eq!(task.metadata["aeon.base"], "main");
        // The arguments make a run: the CLI the sender named is its agent.
        let (task, ..) = crate::mcp::protocol::check_dispatch(&run_args(&b, &codex())).unwrap();
        assert_eq!(task.meta("liminal.agent"), Some("Codex"));
    }

    #[test]
    fn briefs_are_read_from_the_tree() {
        let scratch = Scratch::new();
        let dir = scratch.0.join("tasks/briefs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("T1.md"), "x").unwrap();
        assert!(brief_in(&scratch.0, "tasks/briefs/T1.md"));
        assert!(!brief_in(&scratch.0, "tasks/briefs/T2.md"));
        assert!(!brief_in(&scratch.0, "tasks/briefs"));
    }

    #[test]
    fn a_sender_inside_a_run_is_refused() {
        let scratch = Scratch::new();
        let log = scratch.0.join("audit.jsonl");
        let started = Arc::new(Mutex::new(Vec::new()));
        let d = dispatcher(log.clone(), started.clone(), true);
        let e = d.handle(&obj("codex"), 7).unwrap_err();
        assert!(e.contains("inside the run's tree"));
        assert!(started.lock().unwrap().is_empty());
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .contains("inside the run's tree")
        );
    }

    #[test]
    fn dispatch_requests_are_admitted_and_refused() {
        let installed = vec![Installed {
            cli: "codex".into(),
            path: "p".into(),
            version: None,
            provider: String::new(),
            probe: String::new(),
            first_seen: String::new(),
            last_seen: String::new(),
            ..Installed::default()
        }];
        let ok = DispatchRequest {
            task: "T1::Aeon".into(),
            cli: "codex".into(),
            args: vec![],
            sender_pid: 10,
            brief: "tasks/briefs/T1.md".into(),
            base: "main".into(),
        };
        let tree = Tree {
            brief: &|b| b == "tasks/briefs/T1.md",
            base: &|b| b == "main",
        };
        let mut log = Vec::new();
        let mut audit =
            |r: &DispatchRequest, d: &Result<(), String>| log.push(audit_line(r, d, "t"));
        assert_eq!(
            admit_dispatch(&ok, |_| false, &installed, &tree, &mut audit),
            Ok(())
        );
        assert!(
            admit_dispatch(&ok, |p| p == 10, &installed, &tree, &mut audit)
                .unwrap_err()
                .contains("inside the run's tree")
        );
        let missing = DispatchRequest {
            cli: "grok".into(),
            ..ok.clone()
        };
        assert!(
            admit_dispatch(&missing, |_| false, &installed, &tree, &mut audit)
                .unwrap_err()
                .contains("not an installed CLI")
        );
        let bad = DispatchRequest {
            task: "T1".into(),
            ..ok.clone()
        };
        assert!(admit_dispatch(&bad, |_| false, &installed, &tree, &mut audit).is_err());
        assert_eq!(log.len(), 4);
        assert!(log[0].contains("admitted") && log[1].contains("inside the run's tree"));
        assert!(
            log[0].contains("\"brief\":\"tasks/briefs/T1.md\"")
                && log[0].contains("\"base\":\"main\"")
        );
        let refused = |r: DispatchRequest, log: &mut Vec<String>| {
            let mut audit =
                |r: &DispatchRequest, d: &Result<(), String>| log.push(audit_line(r, d, "t"));
            admit_dispatch(&r, |_| false, &installed, &tree, &mut audit).unwrap_err()
        };
        let mut log = Vec::new();
        for (brief, why) in [
            ("../secrets/T1.md", "brief outside the project folder"),
            ("/etc/T1.md", "brief outside the project folder"),
            ("C:/x/T1.md", "brief outside the project folder"),
            ("tasks\\..\\..\\T1.md", "brief outside the project folder"),
            ("", "brief outside the project folder"),
            ("tasks/briefs/T2.md", "brief missing"),
        ] {
            let r = DispatchRequest {
                brief: brief.into(),
                ..ok.clone()
            };
            assert!(refused(r, &mut log).contains(why), "{brief}");
        }
        for (base, why) in [
            ("feature", "base branch missing"),
            ("--upload-pack=x", "base is not a branch name"),
            ("main..evil", "base is not a branch name"),
            ("", "base is not a branch name"),
        ] {
            let r = DispatchRequest {
                base: base.into(),
                ..ok.clone()
            };
            assert!(refused(r, &mut log).contains(why), "{base}");
        }
        assert_eq!(log.len(), 10, "every refusal is audited");
        assert!(log[5].contains("brief missing") && log[6].contains("base branch missing"));
    }

    #[test]
    fn descends_walks_parents_to_a_run() {
        let parents = std::collections::BTreeMap::from([(30u32, 20u32), (20, 10), (10, 1), (7, 7)]);
        let parent = |p: u32| parents.get(&p).copied();
        assert!(descends(30, parent, &[10]));
        assert!(descends(10, parent, &[10]));
        assert!(!descends(30, parent, &[99]));
        assert!(!descends(7, parent, &[10]));
        assert!(!descends(5, parent, &[10]));
    }
}
