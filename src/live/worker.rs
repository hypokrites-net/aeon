// SPDX-License-Identifier: BSD-3-Clause
//! A reader on a thread of its own: the view takes the newest answer there
//! is and never waits for the disk. One question is open at a time.
use std::{
    sync::mpsc::{Receiver, Sender, channel},
    time::Duration,
};

pub(super) struct Worker<Q, A> {
    ask: Sender<Q>,
    answers: Receiver<A>,
    asked: bool,
    last: A,
}

impl<Q: Send + 'static, A: Clone + Default + Send + 'static> Worker<Q, A> {
    /// The thread ends with the worker.
    pub fn new(name: &str, mut read: impl FnMut(Q) -> A + Send + 'static) -> Option<Self> {
        let (ask, asks) = channel();
        let (tell, answers) = channel();
        let work = move || {
            for question in asks {
                if tell.send(read(question)).is_err() {
                    break;
                }
            }
        };
        let thread = std::thread::Builder::new().name(name.into());
        thread.spawn(work).ok()?;
        Some(Self {
            ask,
            answers,
            asked: false,
            last: A::default(),
        })
    }

    /// Ask, unless a question is open. `wait` is for a print, which has no
    /// later refresh to show a late answer.
    pub fn ask(&mut self, question: Q, wait: Duration) {
        self.take(Duration::ZERO);
        if !self.asked {
            self.asked = self.ask.send(question).is_ok();
            self.take(wait);
        }
    }

    fn take(&mut self, wait: Duration) {
        if let Ok(answer) = self.answers.recv_timeout(wait) {
            self.last = answer;
            self.asked = false;
        }
    }

    /// Whether no question is open.
    pub fn idle(&self) -> bool {
        !self.asked
    }

    /// The newest answer.
    pub fn answer(&mut self) -> A {
        self.take(Duration::ZERO);
        self.last.clone()
    }

    pub fn clear(&mut self) {
        self.last = A::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_never_waits_for_an_answer() {
        let (go, wait) = channel::<()>();
        let (tell, asked) = channel();
        let mut w = Worker::new("test", move |q: u32| {
            tell.send((q, std::thread::current().id())).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
            vec![q]
        })
        .unwrap();
        // The reader is held up; the view goes on and asks nothing more.
        w.ask(1, Duration::ZERO);
        w.ask(2, Duration::ZERO);
        assert!(w.answer().is_empty());
        go.send(()).unwrap();
        w.take(Duration::from_secs(10));
        assert_eq!(w.answer(), [1]);
        go.send(()).unwrap();
        w.ask(3, Duration::from_secs(10));
        assert_eq!(w.answer(), [3]);
        w.clear();
        assert!(w.answer().is_empty());
        let seen: Vec<_> = asked.try_iter().collect();
        assert_eq!(seen.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 3]);
        assert_ne!(seen[0].1, std::thread::current().id());
    }
}
