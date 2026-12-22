//! Stop a node at known points in its callbacks. Only local IPC, in the test runtime.

#![allow(clippy::result_large_err)]

mod common;

use common::{TempDir, config, eventually, wait_for_it};
use liminal_net::handshake::{self, Admission};
use liminal_net::lifecycle::Stage;
use liminal_net::{Call, Hillock, Interface, Map, NetError, Node, NodeError, Peer, Value, frame, transport};
use serde_json::json;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(3);

struct Owner {
    pause: &'static str,
    entered: Notify,
    resume: Mutex<mpsc::Receiver<()>>,
    events: Mutex<Vec<&'static str>>,
}

impl Owner {
    fn record(&self, event: &'static str) {
        self.events.lock().unwrap().push(event);
        if event == self.pause {
            self.entered.notify_one();
            // A failed assertion must not leave a worker blocked on runtime teardown.
            let _ = self.resume.lock().unwrap().recv_timeout(4 * WAIT);
        }
    }
}

impl Hillock for Owner {
    fn interface(&self) -> Interface {
        Interface::new("test.Owner").method("write", &[], "text")
    }

    fn admits(&self, _: &Peer) -> Result<(), String> {
        self.record("admits");
        Ok(())
    }

    fn attach(&self, _: &Peer) {
        self.record("attach");
    }

    fn request(&self, _: &Call<'_>, _: &str, _: Vec<Value>, _: Map) -> Result<Value, NodeError> {
        self.record("write");
        self.record("written");
        Ok(Value::from("saved"))
    }

    fn detach(&self, _: &Peer) {
        self.record("detach");
    }

    fn integrate(&self, _: &Call<'_>, _: &str, _: &Value) {
        self.record("integrate");
        self.record("integrated");
    }

    fn shutdown(&self) {
        self.record("shutdown");
        assert_ne!(self.pause, "panic", "could not secure data");
    }
}

fn owner(dir: &TempDir, pause: &'static str) -> (Node, Arc<Owner>, mpsc::Sender<()>) {
    let (resume, rx) = mpsc::channel();
    let owner = Arc::new(Owner {
        pause,
        entered: Notify::new(),
        resume: Mutex::new(rx),
        events: Mutex::new(Vec::new()),
    });
    (Node::new(config(dir, "store", "plugin"), owner.clone()), owner, resume)
}

fn serve(node: &Node) -> tokio::task::JoinHandle<String> {
    let node = node.clone();
    tokio::spawn(async move { node.serve().await })
}

fn caller(dir: &TempDir) -> Node {
    Node::new(config(dir, "app", "app"), Arc::new(common::Recorder::default()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_drains_the_write_and_its_reply_before_shutdown() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "write");
    let served = serve(&node);
    let caller = caller(&dir);
    let remote = caller.reach(&node.target(), Some(&wait_for_it)).await.unwrap();
    let handle = node.lend(|_, _| Ok(Value::from("called")));
    let writing = remote.clone();
    let write = tokio::spawn(async move { writing.request("write", vec![], Map::new()).await });
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    node.stop("done");
    assert!(eventually(WAIT, || node.stage() != Stage::Running).await);
    // A second call can still get a reply while the first one is blocked.
    let late = timeout(WAIT, remote.call_handle(handle.id, vec![], Map::new()))
        .await
        .unwrap();
    assert!(matches!(late, Err(NetError::Remote(e)) if e.status == Some(503)));
    assert_eq!(*owner.events.lock().unwrap(), ["admits", "attach", "write"]);
    resume.send(()).unwrap();
    assert_eq!(timeout(WAIT, write).await.unwrap().unwrap().unwrap(), "saved");
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
    assert_eq!(
        *owner.events.lock().unwrap(),
        ["admits", "attach", "write", "written", "detach", "shutdown"]
    );
    assert_eq!(node.stage(), Stage::Ended);
    assert_eq!(node.synapses(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_established_peer_gets_a_refusal_during_shutdown() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "shutdown");
    let served = serve(&node);
    let caller = caller(&dir);
    let remote = caller.reach(&node.target(), Some(&wait_for_it)).await.unwrap();
    node.stop("done");
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    assert_eq!(node.stage(), Stage::Securing);
    let result = timeout(WAIT, remote.request("write", vec![], Map::new()))
        .await
        .unwrap();
    let Err(NetError::Remote(error)) = result else {
        panic!("expected a refusal, got {result:?}");
    };
    assert_eq!(error.kind, "Refused");
    assert_eq!(error.status, Some(503));
    assert!(error.message.contains("securing"));
    assert!(!owner.events.lock().unwrap().contains(&"write"));
    resume.send(()).unwrap();
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
    timeout(WAIT, remote.closed()).await.unwrap();
}

async fn connect(node: &Node) -> transport::Conn {
    timeout(WAIT, async {
        loop {
            if let Ok(conn) = transport::connect(&node.config().address(), WAIT).await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn stop_during_admission_refuses_the_peer_without_attaching() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "admits");
    let served = serve(&node);
    let caller = caller(&dir);
    let mut conn = connect(&node).await;
    let reaching =
        tokio::spawn(
            async move { handshake::reach(&mut conn, &caller.config().key, "store", &caller.peer(), WAIT).await },
        );
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    node.stop("done");
    assert!(eventually(WAIT, || node.stage() != Stage::Running).await);
    resume.send(()).unwrap();
    assert!(matches!(
        reaching.await.unwrap(),
        Ok(Admission::Refused { retry: true, .. })
    ));
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
    assert_eq!(*owner.events.lock().unwrap(), ["admits", "shutdown"]);
}

#[tokio::test]
async fn stop_drains_integration_and_refuses_a_request_split_across_stop() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "integrate");
    let served = serve(&node);
    let caller = caller(&dir);
    let mut conn = connect(&node).await;
    let peer = handshake::reach(&mut conn, &caller.config().key, "store", &caller.peer(), WAIT).await;
    assert!(matches!(peer, Ok(Admission::Admitted { .. })));
    let signal = json!({"op":"fire", "signal":"line", "from":"app", "seq":1, "data":"one"});
    frame::write(&mut conn, &signal).await.unwrap();
    let request = frame::encode(&json!({"op":"request", "id":7, "method":"write"})).unwrap();
    conn.write_all(&request[..2]).await.unwrap();
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    node.stop("done");
    conn.write_all(&request[2..]).await.unwrap();
    let reply = timeout(WAIT, frame::read(&mut conn)).await.unwrap().unwrap().unwrap();
    assert_eq!(reply["id"], 7);
    assert_eq!(reply["error"]["status"], 503);
    assert_eq!(*owner.events.lock().unwrap(), ["admits", "attach", "integrate"]);
    resume.send(()).unwrap();
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
    assert_eq!(
        *owner.events.lock().unwrap(),
        ["admits", "attach", "integrate", "integrated", "detach", "shutdown"]
    );
}

#[tokio::test]
async fn an_overdue_write_loses_its_transport_but_keeps_the_store_until_it_returns() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "write");
    let served = serve(&node);
    let caller = caller(&dir);
    let remote = caller.reach(&node.target(), Some(&wait_for_it)).await.unwrap();
    let write = tokio::spawn(async move { remote.request("write", vec![], Map::new()).await });
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    node.stop("done");
    // The five-second budget bounds the reply, never the data owner's callback.
    assert!(matches!(
        timeout(3 * WAIT, write).await.unwrap().unwrap(),
        Err(NetError::Closed)
    ));
    assert_eq!(node.stage(), Stage::Securing);
    assert_eq!(*owner.events.lock().unwrap(), ["admits", "attach", "write"]);
    let twin = Node::new(node.config().clone(), Arc::new(common::Recorder::default()));
    assert!(twin.serve().await.starts_with("another node answers"));
    resume.send(()).unwrap();
    let reason = timeout(WAIT, served).await.unwrap().unwrap();
    assert!(reason.contains("still draining after 5 s"), "{reason}");
    assert_eq!(
        *owner.events.lock().unwrap(),
        ["admits", "attach", "write", "written", "detach", "shutdown"]
    );
}

#[tokio::test]
async fn a_failed_shutdown_is_reported_and_never_run_twice() {
    let dir = TempDir::new();
    let (node, owner, _) = owner(&dir, "panic");
    node.stop("done");
    assert!(node.serve().await.contains("shutdown failed"));
    assert!(node.serve().await.contains("already served"));
    assert_eq!(*owner.events.lock().unwrap(), ["shutdown"]);
}

/// Listening means holding the address: from the bind, through the drain and the owner's shutdown, to the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_is_listening_from_its_bind_until_its_address_is_free() {
    let dir = TempDir::new();
    let (node, owner, resume) = owner(&dir, "shutdown");
    assert!(!node.is_listening(), "before serve");
    let served = serve(&node);
    assert!(eventually(WAIT, || node.is_listening()).await, "once bound");
    assert_eq!(node.stage(), Stage::Running);

    // Another node of the same name fails to bind, and neither one's answer changes.
    let twin = Node::new(node.config().clone(), Arc::new(common::Recorder::default()));
    assert!(twin.serve().await.starts_with("another node answers"));
    assert!(!twin.is_listening() && node.is_listening());

    node.stop("done");
    timeout(WAIT, owner.entered.notified()).await.unwrap();
    assert_eq!(node.stage(), Stage::Securing);
    assert!(node.is_listening(), "it still holds its address while securing");
    assert!(twin.serve().await.starts_with("another node answers"));

    resume.send(()).unwrap();
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
    assert_eq!(node.stage(), Stage::Ended);
    assert!(!node.is_listening(), "ended");
    // The address is free: a new node takes it.
    let next = Node::new(node.config().clone(), Arc::new(common::Recorder::default()));
    let serving = serve(&next);
    assert!(eventually(WAIT, || next.is_listening()).await);
    next.stop("over");
    assert_eq!(timeout(WAIT, serving).await.unwrap().unwrap(), "over");
    assert!(!next.is_listening());

    // Serving an ended node again binds nothing.
    assert!(node.serve().await.contains("already served"));
    assert!(!node.is_listening());
}

/// Its last word on a synapse, after every answer: what a peer still waits for then was never taken.
#[tokio::test]
async fn a_node_that_ends_in_order_says_so_last() {
    let dir = TempDir::new();
    let (node, _, _) = owner(&dir, "none");
    let served = serve(&node);
    let caller = caller(&dir);
    let mut conn = connect(&node).await;
    let peer = handshake::reach(&mut conn, &caller.config().key, "store", &caller.peer(), WAIT).await;
    assert!(matches!(peer, Ok(Admission::Admitted { .. })));
    let request = json!({"op":"request", "id":7, "method":"write"});
    frame::write(&mut conn, &request).await.unwrap();
    let mut read = async || timeout(WAIT, frame::read(&mut conn)).await.unwrap();
    assert_eq!(read().await.unwrap().unwrap()["id"], 7);
    node.stop("done");
    assert_eq!(read().await.unwrap().unwrap(), json!({"op":"detach"}));
    assert!(!matches!(read().await, Ok(Some(_))));
    assert_eq!(timeout(WAIT, served).await.unwrap().unwrap(), "done");
}
