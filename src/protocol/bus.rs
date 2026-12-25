// SPDX-License-Identifier: BSD-3-Clause
//! Where events go: Aeon's own event log (what `aeon top` and the store
//! read) and liminal-net, where a subscriber node `aeon-events` takes them.
//!
//! The log holds one canonical (sorted-key) JSON CloudEvent per line. Over
//! liminal-net a publisher reaches `aeon-events` in the `aeon` scope and
//! requests `publish` with the event; when no subscriber is listening the
//! event is in the log only.
use liminal_net::node::scope_text;
use liminal_net::{Call, Hillock, Interface, Map, NetError, Node, NodeConfig, NodeError, Target};
use serde_json::Value;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A place events are published to.
pub trait Sink {
    fn publish(&mut self, event: &Value) -> io::Result<()>;
}

/// Kept in memory, shared with whoever holds a clone (tests, recorders).
#[derive(Clone, Default)]
pub struct Memory(pub Arc<Mutex<Vec<Value>>>);

impl Memory {
    pub fn events(&self) -> Vec<Value> {
        self.0.lock().unwrap().clone()
    }
}

impl Sink for Memory {
    fn publish(&mut self, event: &Value) -> io::Result<()> {
        self.0.lock().unwrap().push(event.clone());
        Ok(())
    }
}

/// `events.jsonl` in Aeon's state dir (AEON_HISTORY_DIR, else
/// `.aeon` under LOCALAPPDATA or HOME).
pub fn log_path() -> io::Result<PathBuf> {
    Ok(crate::history::storage::state_dir()?.join("events.jsonl"))
}

/// Appends each event as one canonical JSON line, in the chain of the state
/// dir the log lies in ([`crate::chain`]).
pub struct EventLog(pub PathBuf);

impl Sink for EventLog {
    fn publish(&mut self, event: &Value) -> io::Result<()> {
        let state = self.0.parent().unwrap_or(Path::new(""));
        crate::chain::append_value(state, crate::chain::Log::Events, event)
    }
}

/// [`EventLog`] for the runs of this machine: how a run ended is signed by
/// the machine, with the agent and the model that did the work.
pub(crate) struct Signed {
    pub path: PathBuf,
    pub keys: std::sync::Arc<dyn crate::sign::Keys>,
}

impl Sink for Signed {
    fn publish(&mut self, event: &Value) -> io::Result<()> {
        let state = self.path.parent().unwrap_or(Path::new(""));
        let log = crate::chain::Log::Events;
        match event {
            Value::Object(map) if crate::identity::is_result(event) => {
                // The key is there, or made, before the ledger is locked.
                let machine = crate::identity::machine(state, &*self.keys);
                crate::chain::append_signed(state, log, map.clone(), &|text| match &machine {
                    Ok(machine) => machine.sign(text),
                    Err(why) => Err(why.clone()),
                })
            }
            _ => crate::chain::append_value(state, log, event),
        }
    }
}

/// Every event in a log, unknown types included; a torn last line is skipped.
pub fn read_log(path: &Path) -> io::Result<Vec<Value>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut events = Vec::new();
    for line in BufReader::new(file).lines() {
        if let Ok(event) = serde_json::from_str::<Value>(&line?)
            && event.is_object()
        {
            events.push(event);
        }
    }
    Ok(events)
}

/// The subscriber's node name and the scope events travel in.
pub const NODE: &str = "aeon-events";

/// The `aeon` scope under the user's liminal-net folder.
pub fn scope(ipc_dir: &Path) -> PathBuf {
    ipc_dir.join("aeon")
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("aeon-events")
        .enable_all()
        .build()
}

/// A liminal-net publisher.
pub struct Net {
    runtime: tokio::runtime::Runtime,
    node: Node,
    to: Target,
}

impl Net {
    /// The user's key and folder (LIMINAL_IPC_DIR).
    pub fn from_env() -> io::Result<Net> {
        let ipc = liminal_net::key::ipc_dir();
        let name = format!(
            "aeon-pub-{}-{}",
            std::process::id(),
            &liminal_net::handshake::nonce()[..8]
        );
        Net::with(NodeConfig::from_env(&name, "aeon", scope(&ipc))?)
    }

    /// A publisher with this node's folder, key, scope and timing.
    pub fn with(config: NodeConfig) -> io::Result<Net> {
        let to = Target::new(NODE, scope_text(&config.scope));
        Ok(Net {
            runtime: runtime()?,
            node: Node::new(config, Arc::new(Publisher)),
            to,
        })
    }

    /// Whether a subscriber took the event (`false`: nobody listening).
    pub fn send(&self, event: &Value) -> io::Result<bool> {
        let answer = self.runtime.block_on(async {
            let remote = self.node.reach(&self.to, None).await?;
            remote
                .request("publish", vec![event.clone()], Map::new())
                .await
        });
        match answer {
            Ok(_) => Ok(true),
            Err(NetError::Unreachable(_)) => Ok(false),
            Err(NetError::Io(e)) if liminal_net::transport::nobody(&e) => Ok(false),
            Err(e) => Err(io::Error::other(e.to_string())),
        }
    }
}

impl Sink for Net {
    fn publish(&mut self, event: &Value) -> io::Result<()> {
        self.send(event).map(|_| ())
    }
}

struct Publisher;

impl Hillock for Publisher {
    fn interface(&self) -> Interface {
        Interface::new("aeon.Publisher")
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

type OnEvent = Box<dyn Fn(&Value) + Send + Sync>;

struct Receiver {
    received: Arc<Mutex<Vec<Value>>>,
    on_event: Option<OnEvent>,
}

impl Hillock for Receiver {
    fn interface(&self) -> Interface {
        Interface::new("aeon.Events").method("publish", &[("event", "map")], "bool")
    }

    fn request(
        &self,
        _: &Call<'_>,
        method: &str,
        args: Vec<Value>,
        _: Map,
    ) -> Result<Value, NodeError> {
        if method != "publish" {
            return Err(NodeError::new("NotInInterface", method));
        }
        let event = args.into_iter().next().unwrap_or(Value::Null);
        if !super::cloudevent::valid(&event) {
            return Err(NodeError::new("BadEvent", "not a CloudEvent"));
        }
        if let Some(on_event) = &self.on_event {
            on_event(&event);
        }
        self.received.lock().unwrap().push(event);
        Ok(Value::Bool(true))
    }
}

/// The `aeon-events` node: takes published events while it lives.
pub struct Subscriber {
    runtime: tokio::runtime::Runtime,
    node: Node,
    received: Arc<Mutex<Vec<Value>>>,
}

impl Subscriber {
    /// Serve `aeon-events` with this folder, key, scope and timing (the
    /// config's name is replaced). `on_event` sees each event as it arrives.
    pub fn serve(mut config: NodeConfig, on_event: Option<OnEvent>) -> io::Result<Subscriber> {
        config.name = NODE.into();
        let forever = Duration::from_secs(60 * 60 * 24 * 365);
        config.timing.start_wait = forever;
        config.timing.grace = forever;
        let runtime = runtime()?;
        let received = Arc::new(Mutex::new(Vec::new()));
        let node = Node::new(
            config,
            Arc::new(Receiver {
                received: received.clone(),
                on_event,
            }),
        );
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
                    "aeon-events did not bind",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(Subscriber {
            runtime,
            node,
            received,
        })
    }

    /// The events taken so far, in order.
    pub fn received(&self) -> Vec<Value> {
        self.received.lock().unwrap().clone()
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.node.stop("subscriber closed");
        let _ = &self.runtime;
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! liminal-net's test transport: a scratch key folder, both nodes in
    //! this process. Nothing starts a process or leaves the machine.
    use super::*;
    use liminal_net::Timing;

    pub(crate) struct Scratch(pub(crate) crate::scratch::Scratch);

    impl Scratch {
        pub(crate) fn new() -> Scratch {
            Scratch(crate::scratch::test_dir("ev"))
        }

        pub(crate) fn config(&self, name: &str) -> NodeConfig {
            let ipc = self.0.join("ipc");
            NodeConfig {
                name: name.into(),
                kind: "aeon".into(),
                scope: scope(&ipc),
                key: liminal_net::key::load_or_create(&ipc).unwrap(),
                ipc_dir: ipc,
                timing: Timing {
                    start_wait: Duration::from_secs(5),
                    grace: Duration::from_millis(200),
                    hello_wait: Duration::from_secs(1),
                    quiet: Duration::from_secs(60),
                    reach_wait: Duration::from_secs(5),
                    coalesce: Duration::from_millis(100),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Scratch;
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};

    fn event(id: &str) -> Value {
        json!({"specversion":"1.0","id":id,"source":"/aeon/run/r1","type":"a2a.v1.TaskStatusUpdateEvent","lmtask":"T1","data":{"z":1,"a":2}})
    }

    #[test]
    fn publishes_over_liminal_net() {
        let scratch = Scratch::new();
        let net = Net::with(scratch.config("aeon-pub-test")).unwrap();
        // Nobody listening: the event is not lost to an error.
        assert!(!net.send(&event("e0")).unwrap());
        let sub = Subscriber::serve(scratch.config("x"), None).unwrap();
        assert!(net.send(&event("e1")).unwrap());
        assert!(net.send(&event("e2")).unwrap());
        let got = sub.received();
        assert_eq!(got, vec![event("e1"), event("e2")]);
        // A non-CloudEvent is refused at the subscriber.
        assert!(net.send(&json!({"id": "x"})).is_err());
    }

    #[test]
    fn log_lines_are_canonical_and_read_back() {
        let scratch = Scratch::new();
        let path = scratch.0.join("state/events.jsonl");
        let mut log = EventLog(path.clone());
        log.publish(&event("e1")).unwrap();
        log.publish(&json!({"type": "x.unknown", "id": "u"}))
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let first = text.lines().next().unwrap();
        assert!(
            first.starts_with(r#"{"data":{"a":2,"z":1},"id":"e1","#),
            "{first}"
        );
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"torn")
            .unwrap();
        let back = read_log(&path).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[1]["type"], "x.unknown");
    }
}
