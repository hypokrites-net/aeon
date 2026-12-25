// SPDX-License-Identifier: BSD-3-Clause
//! A provider with many processes, made up: no process is started and
//! nothing of the machine is read. And its details as pictures.
use super::super::{
    Snapshot,
    board::tests::{rows, some},
    jobs::Pick,
    render,
};
use crate::{Agent, Command, Entry, Lifetime, Member, Tree};

pub const CLAUDE: &str = "Claude (Anthropic)";
const APP: &str = "C:\\Users\\u\\AppData\\Local\\AnthropicClaude\\app-1\\Claude.exe";

/// The tree of Claude's desktop app, which begins with process 100.
fn app(s: &mut Snapshot) -> &mut Tree {
    let trees = &mut s.agents.as_mut().unwrap().trees;
    let app = trees.iter_mut().find(|(id, _)| id.pid == 100);
    &mut app.expect("the fixture has the app").1.1
}

/// One more helper of the app: its number, its kind, its share of the
/// computer from 0 to 1, and its memory in MiB.
pub fn comes(s: &mut Snapshot, pid: u32, kind: &str, share: Option<f64>, mib: u64) {
    let tree = app(s);
    let id = Lifetime {
        pid,
        ..tree.members[0]
    };
    tree.members.push(id);
    tree.processes.push(Member {
        id,
        parent: Some(100),
        entry: Some(Entry::Native(Agent::ClaudeCode)),
        command: Some(Command {
            image: APP.into(),
            argv: vec![format!("--type={kind}")],
            ..Default::default()
        }),
        resident_bytes: Some(mib << 20),
        threads: Some(7),
        cpu_ticks: share.map(|_| 1),
        host_share: share,
    });
    *tree.resident_bytes.value.get_or_insert(0) += u128::from(mib << 20);
    tree.resident_bytes.known += 1;
    tree.open_resources.known += 1;
    tree.cpu_ticks.known += 1;
    *tree.host_share.get_or_insert(0.) += share.unwrap_or(0.);
}

/// That process is no more.
pub fn goes(s: &mut Snapshot, pid: u32) {
    let tree = app(s);
    let at = tree.processes.iter().position(|m| m.id.pid == pid);
    let gone = tree.processes.remove(at.expect("it was there"));
    tree.members.retain(|id| id.pid != pid);
    *tree.resident_bytes.value.get_or_insert(0) -= u128::from(gone.resident_bytes.unwrap_or(0));
    tree.resident_bytes.known -= 1;
    tree.open_resources.known -= 1;
    tree.cpu_ticks.known -= 1;
    *tree.host_share.get_or_insert(0.) -= gone.host_share.unwrap_or(0.);
}

/// A process of the app uses this share of the computer from now on.
pub fn uses(s: &mut Snapshot, pid: u32, share: f64) {
    let tree = app(s);
    let at = tree.processes.iter().position(|m| m.id.pid == pid);
    let one = &mut tree.processes[at.expect("it is there")];
    let before = one.host_share.replace(share).unwrap_or(0.);
    *tree.host_share.get_or_insert(0.) += share - before;
}

/// The view with the panels, and Claude's app with `count` helpers more:
/// most of them alike and idle, one that takes a whole processor of four,
/// one at 0.1%, and one whose kind has a long name.
pub fn crowd(count: u32) -> Snapshot {
    let mut s = some();
    for i in 0..count {
        let (kind, share, mib) = match i {
            0 => ("gpu-process", 0.25, 2048),
            1 => ("utility", 0.001, 3),
            2 => ("crashpad-handler-of-a-long-name", 0.0004, 1),
            _ => ("renderer", 0., 100 + u64::from(i)),
        };
        comes(&mut s, 1000 + i, kind, Some(share), mib);
    }
    s
}

/// Opens the details of a row.
pub fn open(s: &mut Snapshot, pick: Pick) {
    s.view.selected = Some(pick);
    s.view.detail = Some(Vec::new());
    s.offset = 0;
    s.refresh_detail();
}

/// The details of a provider with many processes, in both views: what the
/// window and the page look like, to compare before and after a change.
/// `cargo test -- --ignored --nocapture pictures` prints them.
#[test]
#[ignore = "prints the screens"]
fn pictures() {
    let picture = |name: &str, s: &Snapshot| {
        println!("\n=== {name}, {} x {} ===", s.size.0, s.size.1);
        println!("{}", rows(s).join("\n"));
    };
    for (size, count) in [
        ((120, 40), 38),
        ((200, 60), 38),
        ((80, 24), 38),
        ((120, 40), 2),
    ] {
        let mut s = crowd(count);
        s.size = size;
        open(&mut s, Pick::Provider(CLAUDE.into()));
        let name = format!("the details of a provider with {} processes", count + 6);
        picture(&name, &s);
        if count > 2 {
            s.offset = 30;
            picture(&format!("{name}, scrolled"), &s);
        }
    }
    let mut s = crowd(38);
    s.view.board = None;
    s.reconcile();
    for size in [(120, 40), (80, 24)] {
        s.size = size;
        s.view.detail = None;
        picture("the plain table", &s);
        open(&mut s, Pick::Provider(CLAUDE.into()));
        let page = render(&s).0;
        println!(
            "\n=== the plain details of a provider, {} x {} ===",
            size.0, size.1
        );
        println!("{}", page.replace("\r\n", "\n"));
    }
}
