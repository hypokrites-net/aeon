// SPDX-License-Identifier: BSD-3-Clause
//! The control signals that reach a run from outside.
use super::control::{self, Request, Via};
use super::host;
use crate::signals::{Listener, client, fallback_notice};
use std::collections::BTreeSet;
use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

pub(super) struct Inbox {
    sender: Sender<Request>,
    requests: Receiver<Request>,
    /// What came before the run could answer it.
    early: Vec<Request>,
    listeners: Vec<Listener>,
    /// The run's own processes, whose signals to it are refused.
    inside: Arc<Mutex<BTreeSet<u32>>>,
}

impl Inbox {
    pub fn new() -> Self {
        let (sender, requests) = channel();
        Self {
            sender,
            requests,
            early: Vec::new(),
            listeners: Vec::new(),
            inside: Arc::default(),
        }
    }

    /// Aeon as a liminal-net process: signals to its number arrive here. On
    /// Linux they come by the handlers of the `StopGuard` instead.
    pub fn open(mut self) -> Self {
        let sender = self.sender.clone();
        self.listen(client().and_then(|client| {
            Listener::start(client, std::process::id(), move |fire| {
                let _ = sender.send(Request::from_fire(&fire, Via::Pid));
            })
        }));
        self
    }

    /// The object of the run, by which every system tells the sender too.
    pub fn open_object(&mut self, control: u64) {
        if self.listeners.is_empty() {
            return;
        }
        let (sender, inside) = (self.sender.clone(), self.inside.clone());
        let admit = move |fire: &liminal_net::signals::Fire| {
            let inside = inside.lock().unwrap_or_else(|e| e.into_inner());
            control::admit(fire.signal, fire.sender, |pid| inside.contains(&pid))
        };
        let name = control::object_name(control);
        self.listen(client().and_then(|client| {
            Listener::object(client, &name, admit, move |fire| {
                let _ = sender.send(Request::from_fire(&fire, Via::Object));
            })
        }));
    }

    fn listen(&mut self, listener: io::Result<Listener>) {
        match listener {
            Ok(listener) => self.listeners.push(listener),
            Err(e) => _ = fallback_notice(&e),
        }
    }

    pub fn refuse(&self, inside: BTreeSet<u32>) {
        *self.inside.lock().unwrap_or_else(|e| e.into_inner()) = inside;
    }

    /// Whether the run was asked to stop before it could answer.
    pub fn stop_asked(&mut self) -> bool {
        self.early.extend(self.requests.try_iter());
        let mut early = self.early.iter();
        early.any(|request| control::is_stop_verb(request.signal))
    }

    /// Everything that came, in its order.
    pub fn take(&mut self) -> Vec<Request> {
        let received = host::take_received().into_iter();
        let request = |(signal, sender_pid)| Request {
            signal,
            via: Via::Os,
            sender_pid,
            sender_node: None,
            id: None,
            value: None,
        };
        let mut all: Vec<_> = received.map(request).collect();
        all.append(&mut self.early);
        all.extend(self.requests.try_iter());
        all
    }
}
