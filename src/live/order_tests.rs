// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    jobs::{self, Pick},
    tests::{agents_fixture, send},
};
use super::*;

const CLAUDE: &str = "Claude (Anthropic)";

fn job(id: &str, task: Option<&str>) -> Run {
    Run {
        id: id.into(),
        task: task.map(Into::into),
        ..Run::default()
    }
}

/// The ids in the order of the rows, a `/` between the blocks.
fn order(own: &[Model], sort: Sort, reversed: bool) -> String {
    let place = |job: &Run| match (job.id.parse().unwrap_or(0), reversed) {
        (at, false) => at,
        (at, true) => 100 - at,
    };
    let block = |block: &Vec<Model>| {
        let all = block.iter().flat_map(|(_, families)| families).flatten();
        all.map(|j| j.id.as_str()).collect::<Vec<_>>().join(" ")
    };
    blocks(own, sort, reversed, place)
        .each_ref()
        .map(block)
        .join(" / ")
}

#[test]
fn a_task_number_is_compared_as_a_number() {
    let mut ids = ["T10", "T9", "t100", "A200", "T9b", "T009a"];
    ids.sort_by_key(|id| by_number(id));
    assert_eq!(ids, ["A200", "T9", "T009a", "T9b", "T10", "t100"]);
}

#[test]
fn every_order_keeps_what_has_no_number_apart_and_on_top() {
    let mut all = [
        job("1", Some("T10::Shop")),
        job("2", None),
        job("3", Some("T9::Shop")),
        job("4", Some("tidy the shop")),
        job("5", Some("T100")),
    ];
    let told = [
        // worked, tokens, state, title
        (Some(5), Some((1, 1)), "working", "b"),
        (Some(7), None, "idle", "B"),
        (None, Some((9, 9)), "FROZEN", "a"),
        (Some(9), Some((3, 3)), "busy", "A"),
        (Some(6), Some((2, 9)), "waiting", "c"),
    ];
    for (job, (worked, tokens, state, title)) in all.iter_mut().zip(told) {
        job.worked = worked;
        job.tokens = tokens;
        job.state = state.into();
        job.title = Some(title.into());
    }
    let own = [(None, all.iter().map(|j| vec![j]).collect())];
    for (sort, down, up) in [
        (Sort::Task, "2 4 / 3 1 5", "4 2 / 5 1 3"),
        (Sort::Cpu, "2 4 / 1 3 5", "4 2 / 5 3 1"),
        (Sort::Memory, "2 4 / 1 3 5", "4 2 / 5 3 1"),
        (Sort::Time, "2 4 / 1 3 5", "4 2 / 5 3 1"),
        // What is not known stays last, also the other way round.
        (Sort::Worked, "4 2 / 5 1 3", "2 4 / 1 5 3"),
        (Sort::Tokens, "4 2 / 3 5 1", "4 2 / 1 5 3"),
        (Sort::State, "4 2 / 3 5 1", "2 4 / 1 5 3"),
        (Sort::Title, "4 2 / 3 1 5", "2 4 / 5 1 3"),
    ] {
        assert_eq!(order(&own, sort, false), down, "{sort:?}");
        assert_eq!(order(&own, sort, true), up, "{sort:?} reversed");
    }
}

#[test]
fn agents_stay_under_their_session_and_a_model_stands_in_both_blocks() {
    let mut agent = job("4", None);
    agent.depth = 1;
    let (one, two, chat) = (job("1", Some("T2")), job("2", Some("T1")), job("3", None));
    let model = "Claude·opus·high".to_string();
    let own = [(
        Some(&model),
        vec![vec![&one, &agent], vec![&two], vec![&chat]],
    )];
    assert_eq!(order(&own, Sort::Task, false), "3 / 2 1 4");
    let [plain, tasks] = blocks(&own, Sort::Task, false, |_| 0);
    assert_eq!((plain[0].0, tasks[0].0), (Some(&model), Some(&model)));
}

#[test]
fn a_chat_stands_over_the_tasks_of_its_provider_in_every_order() {
    let mut s = agents_fixture();
    s.size = (120, 60);
    // The same model twice: one job with a number and one without.
    let mut chat = s.live[0].clone();
    chat.task = None;
    chat.pid = 777;
    let frame = s.agents.as_mut().unwrap();
    let id = *frame.trees.keys().find(|id| id.pid == 300).unwrap();
    let tree = frame.trees.remove(&id).unwrap();
    frame.trees.insert(crate::Lifetime { pid: 777, ..id }, tree);
    s.live.retain(|row| row.pid != 301);
    s.live.push(chat);
    s.reconcile();
    for _ in Sort::ALL {
        for _ in 0..2 {
            let rows = jobs::rows(&s);
            let at = |pick: &Pick| rows.iter().position(|r| r.pick == *pick);
            let model = |numbered| {
                let own = |r: &&jobs::Row| matches!(&r.pick, Pick::Model(p, _, n) if p == CLAUDE && *n == numbered);
                rows.iter().find(own).map(|r| r.pick.clone()).unwrap()
            };
            let job = |id: &str| Pick::Job(CLAUDE.into(), id.into());
            let places = [model(false), job("777"), model(true), job("200")];
            let places = places.map(|p| at(&p).unwrap());
            assert!(places.is_sorted(), "{:?}: {places:?}", s.view.sort);
            // Each heading has the processes of its own block.
            let now = jobs::Now::of(&s);
            let pids = |numbered| {
                let trees = now.trees(&s, &model(numbered));
                trees.iter().map(|t| t.pid).collect::<Vec<_>>()
            };
            assert_eq!((pids(false), pids(true)), (vec![777], vec![200]));
            let head = |numbered| {
                let own = rows.iter().find(|r| r.pick == model(numbered));
                own.unwrap().lines.join(" ")
            };
            let sums = (
                head(false).contains("180MiB"),
                head(true).contains("408MiB"),
            );
            assert_eq!(sums, (true, true), "{} | {}", head(false), head(true));
            send(&mut s, b"r");
        }
        send(&mut s, b"s");
    }
    assert_eq!(s.view.sort, Sort::Task);
}
