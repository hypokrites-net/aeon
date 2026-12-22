//! The dendrites (NETWORK.md §2): a node's input. One task per synapse: the handshake, the admission, then the
//! requests (concurrent, answered by id), the signals (in order, through the synapse's functions, into the hillock)
//! and the links.

use crate::errors::{NODE_FAILED, NodeError};
use crate::frame;
use crate::functions::Stimulus;
use crate::handshake;
use crate::lifecycle::{FAREWELL, Lifecycle, Stage};
use crate::message::{Op, Peer};
use crate::node::Node;
use crate::transport::Conn;
use crate::{PROTO, Value};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant;

fn retry(node: &Node) -> Op {
    Op::Refused {
        why: node.securing().message,
        retry: true,
    }
}

/// The listener still owns the name during shutdown, but no new peer reaches node code.
pub(crate) async fn refuse(node: Node, mut conn: Conn) {
    let config = node.config();
    if handshake::answer(&mut conn, &config.key, config.timing.hello_wait)
        .await
        .is_ok()
    {
        let _ = frame::write(&mut conn, &retry(&node).to_value()).await;
    }
}

/// A slow peer may hold up its transport only until the drain deadline.
pub(crate) async fn drain_deadline(node: &Node) {
    let mut life = node.inner.life.subscribe();
    let deadline = life.wait_for(|s| s.drain_by.is_some()).await.unwrap().drain_by.unwrap();
    tokio::time::sleep_until(deadline).await;
}

async fn admit(node: &Node, conn: &mut Conn) -> Option<Peer> {
    let inner = &node.inner;
    let config = &inner.config;
    // A wrong key, a silent connection: dropped, never counted.
    let hello = tokio::select! {
        result = handshake::answer(conn, &config.key, config.timing.hello_wait) => result.ok()?,
        _ = drain_deadline(node) => return None,
    };
    let response = if node.stage() != Stage::Running {
        retry(node)
    } else if hello.proto > PROTO {
        Op::Refused {
            why: format!("protocol {} is newer than this node's {PROTO}", hello.proto),
            retry: false,
        }
    } else if hello.node != config.name {
        Op::Refused {
            why: format!("not this node: this is {}", config.name),
            retry: false,
        }
    } else {
        // The node's own code, on a worker thread: it may be Python's, and take the interpreter's lock.
        let (admitting, peer) = (node.clone(), hello.from.clone());
        let admits = tokio::task::spawn_blocking(move || {
            (admitting.stage() == Stage::Running).then(|| admitting.inner.hillock.admits(&peer))
        })
        .await;
        match admits {
            // Commit admission under the same lock as stop, after the policy returns.
            Ok(Some(Ok(()))) if inner.life.send_if_modified(Lifecycle::admit) => Op::Admitted {
                node: config.name.clone(),
                pid: std::process::id(),
                interface: inner.interface_value.clone(),
            },
            Ok(Some(Err(why))) if node.stage() == Stage::Running => Op::Refused { why, retry: false },
            Ok(_) => retry(node),
            Err(_) => Op::Refused {
                why: format!("{} could not decide whether to admit", config.name),
                retry: false,
            },
        }
    };
    let value = response.to_value();
    let sent = tokio::select! {
        result = frame::write(conn, &value) => result.is_ok(),
        _ = drain_deadline(node) => false,
    };
    if matches!(response, Op::Admitted { .. }) {
        if sent {
            return Some(hello.from);
        }
        inner.life.send_modify(Lifecycle::detach);
    }
    None
}

/// Serves one synapse, from its handshake through all of its callbacks.
pub(crate) async fn serve(node: Node, mut conn: Conn, id: u64) {
    let Some(peer) = admit(&node, &mut conn).await else {
        return;
    };
    let inner = node.inner.clone();
    let _ = tokio::task::spawn_blocking({
        let (inner, peer) = (inner.clone(), peer.clone());
        move || inner.hillock.attach(&peer)
    })
    .await;

    let (reader, writer) = tokio::io::split(conn);
    let (tx, replies) = mpsc::unbounded_channel();
    let (refuse, refusals) = mpsc::channel(1);
    let (flushed, written) = oneshot::channel();
    let writing = write_replies(node.clone(), writer, replies, refusals, flushed);
    node.spawn_transport_past(FAREWELL, writing);
    let (signals, inbox) = mpsc::unbounded_channel::<Stimulus>();
    let integrating = tokio::spawn(integrate(node.clone(), peer.clone(), inbox));

    let mut requests = JoinSet::new();
    let mut life = inner.life.subscribe();
    let mut reading = Box::pin(read_op(reader));
    loop {
        let (reader, op) = tokio::select! {
            biased;
            _ = life.wait_for(|s| s.stage != Stage::Running) => {
                // Keep the partially read frame intact. This task can only refuse.
                node.spawn_transport(refuse_requests(node.clone(), reading, refuse));
                break;
            }
            _ = requests.join_next(), if !requests.is_empty() => continue,
            result = &mut reading => result,
        };
        let Some(op) = op else { break };
        reading.set(read_op(reader));
        if node.stage() != Stage::Running {
            if let Some(reply) = refusal_for(&node, &op) {
                let _ = tx.send(reply);
            }
            continue;
        }
        match op {
            Op::Request {
                id: request,
                handle,
                method,
                args,
                kwargs,
                ..
            } => {
                let (node, peer, tx) = (node.clone(), peer.clone(), tx.clone());
                requests.spawn(async move {
                    let result =
                        tokio::task::spawn_blocking(move || node.answer(&peer, handle, &method, args, kwargs)).await;
                    let reply = match result {
                        Ok(Ok(value)) => Op::Answer { id: request, value },
                        Ok(Err(e)) => Op::Error {
                            id: request,
                            error: e.to_record(),
                        },
                        Err(failed) => Op::Error {
                            id: request,
                            error: NodeError::new(NODE_FAILED, format!("the node's code failed: {failed}")).to_record(),
                        },
                    };
                    let _ = tx.send(reply.to_value());
                });
            }
            Op::Fire {
                signal,
                from,
                seq,
                data,
            } => {
                let _ = signals.send(Stimulus {
                    signal,
                    from,
                    seq,
                    data,
                });
            }
            Op::Link {
                id: request,
                signal,
                to,
                functions,
            } => {
                let reply = node.add_link(signal, to, &functions, id);
                let _ = tx.send(answer(request, reply).to_value());
            }
            Op::Unlink {
                id: request,
                signal,
                to,
            } => {
                node.remove_link(&signal, &to);
                let _ = tx.send(
                    Op::Answer {
                        id: request,
                        value: Value::Null,
                    }
                    .to_value(),
                );
            }
            Op::Tune {
                id: request,
                signal,
                to,
                functions,
            } => {
                let reply = node.tune_link(&signal, &to, &functions);
                let _ = tx.send(answer(request, reply).to_value());
            }
            Op::Release { handles } => inner.handles.release(&handles),
            Op::Detach => break,
            _ => break,
        }
    }

    // Requests may still be using the store even if their peer has gone.
    drop(signals);
    drop(tx);
    while requests.join_next().await.is_some() {}
    let _ = integrating.await;
    let _ = written.await;
    node.drop_links_made_on(id);
    inner.handles.release_synapse(id);
    let _ = tokio::task::spawn_blocking({
        let inner = inner.clone();
        move || inner.hillock.detach(&peer)
    })
    .await;
    inner.life.send_modify(Lifecycle::detach);
}

/// A single writer owns frame boundaries. Refusals have their own bounded queue
/// so even a peer sending continuously cannot extend the drain of earlier replies.
///
/// A node that ends in order says so last, with a `detach`: whatever it took is answered by then, so what the peer
/// still waits for was never taken. A process that dies, or an overdue drain, just closes.
async fn write_replies(
    node: Node,
    mut writer: WriteHalf<Conn>,
    mut replies: mpsc::UnboundedReceiver<Value>,
    mut refusals: mpsc::Receiver<Value>,
    flushed: oneshot::Sender<()>,
) {
    let drain = async {
        loop {
            let value = tokio::select! {
                biased;
                reply = replies.recv() => match reply {
                    Some(value) => value,
                    None => break,
                },
                Some(value) = refusals.recv() => value,
            };
            frame::write(&mut writer, &value).await?;
        }
        Ok::<_, crate::NetError>(())
    };
    tokio::select! {
        _ = drain_deadline(&node) => return,
        result = drain => if result.is_err() { return },
    }
    let _ = flushed.send(());
    while let Some(value) = refusals.recv().await {
        if frame::write(&mut writer, &value).await.is_err() {
            return;
        }
    }
    if node.stage() != Stage::Running {
        let _ = frame::write(&mut writer, &Op::Detach.to_value()).await;
    }
}

async fn read_op(mut reader: ReadHalf<Conn>) -> (ReadHalf<Conn>, Option<Op>) {
    let op = frame::read(&mut reader)
        .await
        .ok()
        .flatten()
        .and_then(|v| Op::from_value(v).ok());
    (reader, op)
}

fn refusal_for(node: &Node, op: &Op) -> Option<Value> {
    let id = match op {
        Op::Request { id, .. } | Op::Link { id, .. } | Op::Unlink { id, .. } | Op::Tune { id, .. } => *id,
        _ => return None,
    };
    Some(answer(id, Err(node.securing())).to_value())
}

async fn refuse_requests(
    node: Node,
    reading: impl Future<Output = (ReadHalf<Conn>, Option<Op>)>,
    refuse: mpsc::Sender<Value>,
) {
    let read = async {
        let (mut reader, mut op) = reading.await;
        while let Some(message) = op {
            if matches!(message, Op::Detach) {
                break;
            }
            if let Some(value) = refusal_for(&node, &message)
                && refuse.send(value).await.is_err()
            {
                break;
            }
            (reader, op) = read_op(reader).await;
        }
    };
    tokio::select! {
        _ = read => {}
        _ = refuse.closed() => {}
    }
}

fn answer(id: u64, reply: Result<(), NodeError>) -> Op {
    match reply {
        Ok(()) => Op::Answer { id, value: Value::Null },
        Err(e) => Op::Error {
            id,
            error: e.to_record(),
        },
    }
}

/// The signals of one synapse, in the order they came: through the receiver's functions, then into the hillock.
async fn integrate(node: Node, peer: Peer, mut inbox: mpsc::UnboundedReceiver<Stimulus>) {
    while !node.inner.life.borrow().overdue() {
        let due = node.receiver_due(&peer.name);
        let stimulus = tokio::select! {
            received = inbox.recv() => match received {
                Some(stimulus) => Some(stimulus),
                None => break,
            },
            _ = sleep_until(due) => None,
        };
        let now = Instant::now();
        // The receiver's functions are its own code, on a worker thread: they may be Python's.
        let (receiving, from) = (node.clone(), peer.name.clone());
        let passed = tokio::task::spawn_blocking(move || {
            if receiving.inner.life.borrow().overdue() {
                return Vec::new();
            }
            match stimulus {
                Some(stimulus) => receiving.receive_through(stimulus, now),
                None => receiving.receive_tick(&from, now),
            }
        })
        .await
        .unwrap_or_default();
        for stimulus in passed {
            if node.inner.life.borrow().overdue() {
                return;
            }
            node.integrate(&peer, stimulus).await;
        }
    }
}

pub(crate) async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due).await,
        None => std::future::pending::<()>().await,
    }
}
