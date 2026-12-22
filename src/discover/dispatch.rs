// SPDX-License-Identifier: BSD-3-Clause
//! T1521b: dispatch requests over liminal-net. Aeon serves the node
//! `aeon-dispatch` in the `aeon` scope; a request object
//! `{"kind": "aeon-dispatch", "task": "TASK::PROJECT", "cli": "codex",
//! "args": [...], "brief": "tasks/briefs/T1.md", "base": "main",
//! "user": "..."}` goes to the method `dispatch`. The sender's
//! pid is the transport's, never the request's. Each request is admitted by
//! `admit_dispatch` (same user, not from inside a run's tree, an installed
//! CLI), every decision is written to the audit file, and an admitted one
//! starts `aeon run --a2a` the way `aeon run` and MCP `dispatch` do.
use super::{DispatchRequest, Installed, Tree, admit_dispatch, audit_line};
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
        sender_user: s("user")?,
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
    let mut command = std::process::Command::new("git");
    command
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{base}"))
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.status().is_ok_and(|s| s.success())
}

type Inside = Box<dyn Fn(u32) -> bool + Send + Sync>;
type List = Box<dyn Fn() -> Vec<Installed> + Send + Sync>;
type Start = Box<dyn Fn(&DispatchRequest, &Installed) -> Result<Value, String> + Send + Sync>;
type Exists = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// What the node does with each request.
pub struct Dispatcher {
    pub me: String,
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
        let at = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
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
        admit_dispatch(&req, &self.me, &self.inside, &installed, &tree, &mut write)?;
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
        }
    }

    fn dispatcher(audit: PathBuf, started: Started, inside: bool) -> Dispatcher {
        Dispatcher {
            me: "me".into(),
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

    fn obj(user: &str, cli: &str) -> Value {
        json!({"kind": KIND, "task": "T1::Aeon", "cli": cli, "args": ["exec", "x"], "user": user,
            "brief": "tasks/briefs/T1.md", "base": "main"})
    }

    #[test]
    fn request_objects_parse_with_the_transport_pid() {
        let r = request(&obj("me", "codex"), 42).unwrap();
        assert_eq!(r.sender_pid, 42);
        assert_eq!(r.args, ["exec", "x"]);
        assert_eq!(
            (r.brief.as_str(), r.base.as_str()),
            ("tasks/briefs/T1.md", "main")
        );
        let mut no_brief = obj("me", "codex");
        no_brief.as_object_mut().unwrap().remove("brief");
        assert!(
            request(&no_brief, 1)
                .unwrap_err()
                .contains("brief is required")
        );
        let mut no_base = obj("me", "codex");
        no_base.as_object_mut().unwrap().remove("base");
        assert!(
            request(&no_base, 1)
                .unwrap_err()
                .contains("base is required")
        );
        assert!(request(&json!({"kind": "other"}), 1).is_err());
        assert!(
            request(
                &json!({"kind": KIND, "task": "T::P", "cli": "c", "user": "u", "args": [1]}),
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
        let ok = send(scratch.config("aeon-dispatch-c1"), &obj("me", "codex")).unwrap();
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
        assert!(send(scratch.config("aeon-dispatch-c2"), &obj("you", "codex")).is_err());
        assert!(send(scratch.config("aeon-dispatch-c3"), &obj("me", "grok")).is_err());
        assert!(send(scratch.config("aeon-dispatch-c4"), &json!({"kind": "x"})).is_err());
        let mut outside = obj("me", "codex");
        outside["brief"] = json!("../T1.md");
        assert!(send(scratch.config("aeon-dispatch-c5"), &outside).is_err());
        let mut no_branch = obj("me", "codex");
        no_branch["base"] = json!("gone");
        assert!(send(scratch.config("aeon-dispatch-c6"), &no_branch).is_err());
        assert_eq!(started.lock().unwrap().len(), 1, "refusals start nothing");
        drop(server);
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 6, "{text}");
        assert!(lines[4].contains("brief outside the project folder"));
        assert!(lines[5].contains("base branch missing"));
        assert!(lines[0].contains("admitted"));
        assert!(lines[1].contains("another user"));
        assert!(lines[2].contains("not an installed CLI"));
        assert!(lines[3].contains("kind must be"));
        let pid = std::process::id().to_string();
        assert!(
            lines[0].contains(&format!("\"sender_pid\":{pid}")),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn the_run_gets_the_brief_and_base() {
        let r = request(&obj("me", "codex"), 1).unwrap();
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
        let e = d.handle(&obj("me", "codex"), 7).unwrap_err();
        assert!(e.contains("inside the run's tree"));
        assert!(started.lock().unwrap().is_empty());
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .contains("inside the run's tree")
        );
    }
}
