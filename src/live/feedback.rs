// SPDX-License-Identifier: BSD-3-Clause
//! Feedback is pinned to the displayed ledger ID, even across a refresh.
use super::{
    Snapshot,
    errand::Errand,
    jobs::{self, Pick},
    keys::{self, Act},
    label,
    menu::First,
    panels::{Hit, Meant, Typed, Window},
    panes,
};
use crate::names::agent_name;
use crate::strike::{self, FAULTS, Strikes};
use serde_json::{Value, json};
use std::{io, path::Path, sync::Arc};

#[derive(Default)]
pub(super) struct Form {
    ids: Vec<String>,
    at: usize,
    reason: String,
    fault: usize,
    proposal: Option<Value>,
    refuse: bool,
    restore: bool,
    offer: Vec<String>,
    error: Option<String>,
    /// Being written.
    saving: bool,
    /// It asks whether the reason may be lost.
    asks: bool,
}

/// Record a decision, and read what counts now. A key that has a window of
/// its own asks the person there meanwhile.
pub(super) fn save(root: &Path, action: &str, args: Value) -> io::Result<(Value, Arc<Strikes>)> {
    let keys = crate::sign::system(root);
    // The keyboard belongs to the view: nothing else can ask on it.
    if let Some(why) = crate::identity::on_terminal(root, &*keys) {
        let ids: Vec<_> = args["run_ids"].as_array().into_iter().flatten().collect();
        let ids: Vec<_> = ids.into_iter().filter_map(Value::as_str).collect();
        let ids = ids.join(" ");
        return Err(io::Error::other(format!(
            "{why}: leave the view and run aeon {}",
            match action {
                strike::STRIKE => format!("invalidate {ids} --reason TEXT"),
                strike::UNDO => format!("validate {ids}"),
                _ => format!("flag --{action} {ids}"),
            }
        )));
    }
    let said = strike::screen(root, action, args, &*keys)?;
    // Neither saved nor failed: nobody knows it here.
    let now = Strikes::load(root).map_err(io::Error::from);
    let now = now.map_err(|e| {
        io::Error::other(format!(
            "what came of it is not known, as the ledger can't be read again: {e}"
        ))
    });
    Ok((said, now?))
}

/// The runs by their names, or many by their number: a long list would leave no
/// room for what is said of them.
fn runs<T: std::borrow::Borrow<str>>(ids: &[T]) -> String {
    match ids.len() {
        0..=3 => label(&ids.join(", "), 256),
        n => format!("{n} runs"),
    }
}

/// What was written of the decision on `id`, by what the command answered. An
/// error when that is nothing.
fn written(id: &str, answer: &Value) -> Result<String, String> {
    let ids = |key: &str| {
        let all = answer[key].as_array().into_iter().flatten();
        all.filter_map(|row| row.as_str().or_else(|| row["run_id"].as_str()))
    };
    let names = |keys: &[&str]| {
        let all: Vec<_> = keys.iter().flat_map(|key| ids(key)).collect();
        (!all.is_empty()).then(|| runs(&all))
    };
    let why = answer["why_not"].as_object().into_iter().flatten();
    let why: std::collections::BTreeSet<_> = why.filter_map(|(_, why)| why.as_str()).collect();
    let why = why.into_iter().collect::<Vec<_>>().join("; ");
    let why = Some(why).filter(|why| !why.is_empty());
    // Several runs may be decided at once, each with an outcome of its own.
    if let Some(done) = names(&["struck", "restored", "refused"]) {
        let mut said = format!("Feedback saved for {done}");
        for (keys, less) in [
            (&["pending"][..], "only a flag"),
            (&["already", "not_struck", "skipped"], "nothing"),
        ] {
            if let Some(rest) = names(keys) {
                said += &format!(", {less} for {rest}");
            }
        }
        return Ok(said);
    }
    if let Some(flagged) = names(&["pending"]) {
        return Ok(format!(
            "Only a flag was saved for {flagged}, and nothing is decided: {}",
            why.unwrap_or_else(|| "somebody else decides".into())
        ));
    }
    let why = match why {
        Some(why) => why,
        None if names(&["already"]).is_some() => "it is left out already".into(),
        None if names(&["not_struck"]).is_some() => "it counts already".into(),
        None if names(&["skipped"]).is_some() => {
            "a run that has landed is struck with aeon strike RUN-ID --include-landed --reason TEXT"
                .into()
        }
        None => "the answer names no run".into(),
    };
    Err(format!("Nothing was saved for {id}: {why}"))
}

impl Snapshot {
    /// The job id is usually a PID. Never treat it as a ledger ID.
    pub(super) fn job_record(&self, job: &super::runs::Run) -> Option<&str> {
        let task = job.task.as_deref()?;
        let runs = &self.strikes.feedback.runs;
        let past = self.past();
        let open = past.open.iter().filter_map(|id| runs.get_key_value(id));
        let mut found = open.filter(|(_, r)| {
            if r["task"] != task {
                return false;
            }
            let Some(a) = r["agent"].as_str() else {
                return false;
            };
            let agent = agent_name(a);
            job.provider
                .to_ascii_lowercase()
                .starts_with(&agent.to_ascii_lowercase())
                || self.provider_of(a) == job.provider
        });
        let (id, _) = found.next()?;
        found.next().is_none().then_some(id)
    }

    fn feedback_ids(&self) -> Option<Vec<String>> {
        let pick = self.view.selected.as_ref()?;
        let runs = &self.strikes.feedback.runs;
        match pick {
            Pick::Zombie(_, id) if runs.contains_key(id) => Some(vec![id.clone()]),
            Pick::Job(_, id) => {
                let jobs = jobs::all(self);
                let job = jobs.iter().find(|j| j.id == *id)?;
                Some(vec![self.job_record(job)?.to_owned()])
            }
            Pick::Provider(p) | Pick::Record(p, _) => {
                let mut ids = self.past().of(p).to_vec();
                // The run of the selected row first.
                if let Pick::Record(_, id) = pick {
                    ids.sort_by_key(|other| other != id);
                }
                (!ids.is_empty()).then_some(ids)
            }
            _ => None,
        }
    }

    pub(super) fn feedback_label(&self) -> Option<String> {
        let ids = self.feedback_ids()?;
        let id = ids.first()?;
        Some(
            if self
                .strikes
                .feedback
                .pending
                .values()
                .any(|p| p["run_id"] == *id)
            {
                "Review"
            } else if self.strikes.has(id) {
                "Restore"
            } else {
                "Strike"
            }
            .into(),
        )
    }

    pub(super) fn open_form(&mut self) {
        if let Some(ids) = self.feedback_ids() {
            self.form_of(ids, 0);
        }
    }

    /// The form of these runs, on the one at `at`.
    pub(super) fn form_of(&mut self, ids: Vec<String>, at: usize) {
        let mut f = Form {
            ids,
            at,
            ..Default::default()
        };
        f.select(self);
        self.view.form = Some(f);
    }

    /// The keys that this form alone has. False: it is none of them.
    pub(super) fn form_key(&mut self, key: u8) -> bool {
        let Some(mut f) = self.view.form.take() else {
            return false;
        };
        f.error = None;
        let mut own = !f.asks;
        match key {
            _ if f.asks => {}
            // The answer comes to the form as it was sent.
            _ if f.saving => own = key != keys::ESC,
            keys::UP | keys::DOWN if f.offer.is_empty() && f.reason.is_empty() => {
                f.at = if key == keys::UP {
                    f.at.saturating_sub(1)
                } else {
                    (f.at + 1).min(f.ids.len() - 1)
                };
                f.select(self);
            }
            keys::LEFT | keys::RIGHT if f.proposal.is_some() => f.refuse = !f.refuse,
            keys::LEFT | keys::RIGHT => {
                f.fault = (f.fault + if key == keys::LEFT { 2 } else { 1 }) % 3
            }
            _ => own = false,
        }
        self.view.form = Some(f);
        own
    }

    pub(super) fn form_meant(&mut self, meant: Meant, logs: &Path) {
        let Some(mut f) = self.view.form.take() else {
            return;
        };
        f.asks = meant == Meant::Ask;
        match meant {
            Meant::Back | Meant::Beside => return,
            Meant::Typed(reason) => f.reason = reason,
            Meant::Take if !f.saving => {
                let Some(root) = logs.parent().filter(|p| !p.as_os_str().is_empty()) else {
                    self.view.said = Some("No state directory".into());
                    return;
                };
                let plain = f.proposal.is_none() && !f.restore && f.offer.is_empty();
                if plain && self.landed(&f.ids[f.at]) {
                    f.error = Some("Not struck: a landed run is struck by a command".into());
                    self.view.form = Some(f);
                    return;
                }
                let (action, args) = f.request();
                f.saving = true;
                self.view.wants.push(Errand::Feedback {
                    root: root.to_owned(),
                    action,
                    args,
                    // An offer is about others than the run of the form.
                    id: match f.offer.is_empty() {
                        true => f.ids[f.at].clone(),
                        false => runs(&f.offer),
                    },
                });
            }
            _ => {}
        }
        self.view.form = Some(f);
    }

    fn landed(&self, id: &str) -> bool {
        let run = self.strikes.feedback.runs.get(id);
        run.is_some_and(|r| r["landed"] == true)
    }

    /// What came of a decision about `id`, one run or several: their rows show
    /// it now.
    pub(super) fn saved(&mut self, id: &str, result: io::Result<(Value, Arc<Strikes>)>) {
        // None: closed meanwhile.
        let form = self.view.form.take_if(|f| f.saving);
        let result = match result {
            Ok((answer, strikes)) => {
                self.outcomes = self.outcomes.judged(&strikes);
                self.strikes = strikes;
                written(id, &answer).map(|said| (said, answer))
            }
            // Something may be written that does not count: the error says it.
            Err(e) => Err(format!("Feedback for {id}: {e}")),
        };
        // Names out of the ledger may be in it.
        let clean = |text: String| label(&text, 1050);
        let result = result
            .map(|(said, answer)| (clean(said), answer))
            .map_err(clean);
        let answer = match result {
            Ok((said, answer)) => {
                self.view.said = Some(said);
                answer
            }
            Err(why) => {
                match form {
                    Some(mut f) => {
                        (f.saving, f.error) = (false, Some(why));
                        self.view.form = Some(f);
                    }
                    None => self.view.said = Some(why),
                }
                return;
            }
        };
        let offer: Vec<String> =
            serde_json::from_value(answer["similar"].clone()).unwrap_or_default();
        let Some(mut f) = form.filter(|_| !offer.is_empty()) else {
            return self.reconcile();
        };
        if let Some(p) = f.proposal.take() {
            f.reason = p["reason"].as_str().unwrap_or_default().into();
            f.fault = FAULTS.iter().position(|k| p["fault"] == *k).unwrap_or(2);
        }
        (f.saving, f.offer) = (false, offer);
        self.view.form = Some(f);
    }

    /// The entry of the first line in this place, whichever view drew it.
    fn first_act(&self, x: u16, y: u16) -> Option<Act> {
        if y != self.size.1 || !self.has_bar() {
            return None;
        }
        if self.board().is_none() {
            return super::bar::bar(self).at(x);
        }
        let (place, Hit::Menu(i)) = self.board_screen()?.found(x, y)? else {
            return None;
        };
        let First::Entries(line) = self.first_line() else {
            return None;
        };
        let cell = usize::from(x).saturating_sub(1 + place.x);
        line.entries.get(i)?.at(cell)
    }

    /// Whether the click ends the view.
    pub(super) fn click(&mut self, x: u16, y: u16, logs: &Path) -> bool {
        // The first line first, whatever is open over the rest: what it shows
        // is what its keys do now.
        if self.view.pause.is_none() {
            if let Some(act) = self.first_act(x, y) {
                return self.press(act, logs);
            }
            if self.view.form.is_some() && y == self.size.1 && self.has_bar() {
                // `Enter Save  Esc Cancel`, which the panels indent by a cell.
                return self.handle(if x <= 11 { keys::ENTER } else { keys::ESC }, logs);
            }
        }
        if self.view.confirm.is_some() || self.view.editing && self.view.help.is_none() {
            return false;
        }
        if self.view.pause.is_some() {
            self.hold_click(x, y, logs);
            return false;
        }
        if let Some(screen) = self.settings_screen() {
            self.over_click(screen.at(x, y), logs);
            return false;
        }
        if self.board().is_some() {
            return self.board_click(x, y, logs).unwrap_or(false);
        }
        let bar = u16::from(self.has_bar());
        // Between the entries of the first line is nothing.
        if self.view.form.is_some() || y == self.size.1 && bar == 1 {
            return false;
        }
        if self.view.help.is_some() {
            // Above the bar a click closes the help.
            self.view.help = None;
            return false;
        }
        if self.has_menu() && y + bar == self.size.1 {
            let act = super::bar::menu(self).at(x);
            return act.is_some_and(|act| self.press(act, logs));
        }
        if let Some((rows, hits, _)) = self.window_screen() {
            // The first line stands over it.
            let top = hits.iter().map(|(at, _)| at.y).min().unwrap_or(rows.len());
            let head = super::head::head(self);
            let line = rows[..top.min(rows.len())]
                .iter()
                .position(|l| *l == head.text);
            if line == Some(usize::from(y).saturating_sub(1)) {
                let code = head.at(x).and_then(keys::code);
                return code.is_some_and(|code| self.handle(code, logs));
            }
            self.view.said = None;
            self.window_click(super::panels::hit(&hits, x, y), y);
            return false;
        }
        if self.view.detail.is_some() || self.view.page.is_some() {
            return false;
        }
        self.settle();
        let row = self.offset + usize::from(y.saturating_sub(1));
        if row == super::above(self).len() {
            let code = super::head::head(self).at(x).and_then(keys::code);
            return code.is_some_and(|code| self.handle(code, logs));
        }
        let Some(pick) = super::layout(self, Some(row)).2 else {
            return false;
        };
        self.view.selected = Some(pick);
        self.view.follow = true;
        // With the second line open a click chooses the row it is for.
        self.view.said = None;
        self.view.menu.is_none() && self.handle(b'f', logs)
    }
}

impl Form {
    fn select(&mut self, s: &Snapshot) {
        let id = &self.ids[self.at];
        self.proposal = s
            .strikes
            .feedback
            .pending
            .values()
            .find(|p| p["run_id"] == *id)
            .cloned();
        self.restore = self.proposal.is_none() && s.strikes.has(id);
        self.refuse = false;
    }
    fn request(&self) -> (&'static str, Value) {
        let id = &self.ids[self.at];
        if let Some(p) = &self.proposal {
            return (
                if self.refuse { "refuse" } else { "accept" },
                json!({"run_ids":[p["flag_id"]]}),
            );
        }
        if self.restore {
            return (strike::UNDO, json!({"run_ids":[id]}));
        }
        let ids = if self.offer.is_empty() {
            json!([id])
        } else {
            json!(self.offer)
        };
        (
            strike::STRIKE,
            json!({"run_ids":ids,"reason":self.reason,"fault":FAULTS[self.fault]}),
        )
    }

    pub(super) fn window(&self, s: &Snapshot) -> Window {
        let mut lines = vec![];
        let mut reason = None;
        // The panels show it in a frame.
        let frame = 3 * usize::from(s.board().is_some());
        let w = panes::width(s.size).saturating_sub(frame);
        let id = &self.ids[self.at];
        let mut push = |msg: &str| panes::wrap(&mut lines, &label(msg, 1050), w);
        if let Some(e) = &self.error {
            push(e);
        }
        if self.saving {
            push("Saving...");
        }
        push(&format!("Run {} ({}/{})", id, self.at + 1, self.ids.len()));
        if !self.offer.is_empty() {
            push(&format!(
                "Strike {} more with the same cause and line?",
                self.offer.len()
            ));
            push(&self.offer.join(", "));
        } else if let Some(p) = &self.proposal {
            push(if self.refuse {
                "< Refuse >"
            } else {
                "< Accept >"
            });
            for key in ["by", "fault", "reason", "evidence", "fix"] {
                if let Some(t) = p[key].as_str() {
                    push(&format!("{key}: {t}"));
                }
            }
        } else if self.restore {
            push("Count again?");
            push(&s.strikes.why(id).unwrap_or_default());
        } else if s.landed(id) {
            push(&format!(
                "This run has landed. To strike it: aeon strike {id} --include-landed --reason TEXT"
            ));
        } else {
            push(&format!("< {} >", FAULTS[self.fault]));
            reason = (!self.saving).then_some(&self.reason);
        }
        if self.ids.len() > 1 {
            push("Up/Down choose run");
        }
        push(&s.record_line(id));
        if !s.has_bar() {
            push("Enter save  Esc cancel");
        }
        Window {
            title: "a run's record".into(),
            lines,
            typed: reason.map(|text| Typed {
                name: "Reason".into(),
                text: text.clone(),
                ..Typed::default()
            }),
            foot: "Enter saves, Esc closes".into(),
            asks: self.asks,
            ..Window::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{
        render,
        tests::{empty_snapshot, errands},
    };
    #[test]
    fn the_form_of_a_landed_run_has_the_whole_command_and_enter_says_why() {
        let end = json!({"event":"end","agent":"Codex","run_id":"r-1","result":"landed","ts":"2026-12-17T11:59:00Z"});
        let mut s = empty_snapshot();
        s.strikes = Arc::new(Strikes::from_events(&[end]));
        s.view.selected = Some(Pick::Provider("Codex (OpenAI)".into()));
        s.handle(b'f', Path::new("state/logs"));
        let command = "aeon strike r-1 --include-landed --reason TEXT";
        let frame = render(&s).0.replace("\r\n", " ");
        assert!(frame.contains(command) && !frame.contains("Not struck"));
        s.handle(b'\r', Path::new("state/logs"));
        assert!(s.errands().is_empty());
        let frame = render(&s).0.replace("\r\n", " ");
        assert!(frame.contains("Not struck: ") && frame.contains(command));
    }

    /// The runs of an answer by what became of them, and what the view says.
    #[test]
    fn only_what_was_written_is_called_saved() {
        let said = |answer: Value| written("r", &answer);
        for key in ["struck", "restored", "refused"] {
            assert_eq!(said(json!({key: ["r"]})).unwrap(), "Feedback saved for r");
        }
        // An offer is about other runs than the form.
        let many = json!({"struck": ["a", "b"], "already": ["c"], "skipped": ["d"],
            "pending": [{"run_id": "e"}], "why_not": {"d": "it is for Cy", "e": "it is for Ben"}});
        assert_eq!(
            said(many).unwrap(),
            "Feedback saved for a, b, only a flag for e, nothing for c, d"
        );
        let flag = json!({"struck": [], "pending": [{"run_id": "r"}], "why_not": {"r": "no key"}});
        assert_eq!(
            said(flag).unwrap(),
            "Only a flag was saved for r, and nothing is decided: no key"
        );
        for (answer, why) in [
            (json!({}), "the answer names no run"),
            (
                json!({"skipped": ["r", "s", "t"], "why_not": {"r": "b", "s": "a", "t": "b"}}),
                "a; b",
            ),
            (
                json!({"skipped": ["r"], "why_not": {"r": "no key"}}),
                "no key",
            ),
            (
                json!({"struck": [], "already": ["r"]}),
                "it is left out already",
            ),
            (
                json!({"restored": [], "not_struck": ["r"]}),
                "it counts already",
            ),
            (
                json!({"skipped": ["r"]}),
                "a run that has landed is struck with aeon strike RUN-ID --include-landed --reason TEXT",
            ),
        ] {
            let expected = format!("Nothing was saved for r: {why}");
            assert_eq!(said(answer).unwrap_err(), expected);
        }
    }

    /// An offer is about other runs than the one of the form, on which it was
    /// decided before.
    #[test]
    fn what_comes_of_an_offer_names_the_runs_of_the_offer() {
        let mut s = empty_snapshot();
        let form = |offer: &[&str]| Form {
            ids: vec!["a".into()],
            reason: "x".into(),
            offer: offer.iter().map(|id| (*id).to_owned()).collect(),
            ..Default::default()
        };
        for (offer, named) in [
            (&[][..], "a"),
            (&["b", "c"], "b, c"),
            (&["b"; 40], "40 runs"),
        ] {
            s.view.form = Some(form(offer));
            s.handle(b'\r', Path::new("state/logs"));
            let Some(Errand::Feedback { id, .. }) = s.errands().pop() else {
                panic!("nothing was asked for");
            };
            assert_eq!(id, named);
            s.saved(&id, Err(io::Error::other("no \u{1b}[2J")));
            let said = format!("Feedback for {named}: no ?[2J");
            assert_eq!(s.view.form.take().unwrap().error.unwrap(), said);
        }
        // Many are counted, so that there is room for what became of the rest.
        let ids: Vec<_> = (0..30).map(|n| format!("run-{n}")).collect();
        let answer = json!({"struck": ids, "already": ["b"]});
        assert_eq!(
            written("a", &answer).unwrap(),
            "Feedback saved for 30 runs, nothing for b"
        );
    }

    /// The ledger has a person, whose key is in another account.
    #[test]
    fn without_a_key_of_a_person_the_view_says_what_is_missing() {
        let root = crate::scratch::test_dir("feedback-no-key");
        std::fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let path = crate::store::records_file(&root);
        let run = |id: &str| json!({"event":"end","agent":"Codex","model":"m","run_id":id,"ts":"2026-12-17T11:59:00Z","cause":"failed"});
        std::fs::write(&path, format!("{}\n{}\n", run("old"), run("left"))).unwrap();
        let fake = crate::sign::fake::Fake::of(&root);
        let me = crate::identity::first_person(&root, &*fake).unwrap();
        let strike = json!({"run_ids": ["left"], "reason": "wrong"});
        strike::screen(&root, strike::STRIKE, strike, &*fake).unwrap();
        let line = me.unwrap()["public_key"].as_str().unwrap().to_owned();
        let held = crate::sign::Held {
            key: crate::sign::Public::parse(&line).unwrap(),
            keeping: "software".into(),
        };
        crate::identity::tests::command(&root, &["recovery", "--file", "away"]);
        crate::sign::Keys::withdraw(&*fake, &held).unwrap();
        fake.questions();
        let before = std::fs::read_to_string(&path).unwrap();
        let logs = root.join("logs");
        let mut s = empty_snapshot();
        s.strikes = strike::Strikes::load(&root).unwrap();
        let words = |s: &Snapshot| {
            let frame = render(s).0;
            frame.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let helps = |frame: &str| {
            let command = "aeon identity recover --file FILE makes a new one";
            frame.contains("this account has no key of a person") && frame.contains(command)
        };
        // To count one again needs a decision: nothing is written.
        s.form_of(vec!["left".into()], 0);
        s.handle(b'\r', &logs);
        errands(&mut s);
        let frame = words(&s);
        assert!(
            frame.contains("Nothing was saved for left: ") && helps(&frame),
            "{frame}"
        );
        assert!(s.view.form.is_some() && !frame.contains("Feedback saved"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        // The same when the form was closed meanwhile.
        s.handle(b'\r', &logs);
        s.handle(keys::ESC, &logs);
        errands(&mut s);
        let frame = words(&s);
        assert!(s.view.form.is_none() && s.strikes.has("left"));
        assert!(
            frame.contains("Nothing was saved for left: ") && helps(&frame),
            "{frame}"
        );
        // A strike becomes a flag for whoever may decide.
        s.form_of(vec!["old".into()], 0);
        s.handle(b'x', &logs);
        s.handle(b'\r', &logs);
        errands(&mut s);
        let frame = words(&s);
        assert!(s.view.form.is_none() && !s.strikes.has("old"));
        assert!(
            frame.contains("Only a flag was saved for old, and nothing is decided: ")
                && helps(&frame)
                && !frame.contains("Feedback saved"),
            "{frame}"
        );
        // And here nobody accepts it.
        assert_eq!(s.strikes.feedback.pending.len(), 1);
        let before = std::fs::read_to_string(&path).unwrap();
        s.form_of(vec!["old".into()], 0);
        s.handle(b'\r', &logs);
        errands(&mut s);
        let frame = words(&s);
        assert!(
            frame.contains("Feedback for old: not decided: ") && helps(&frame),
            "{frame}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(fake.questions().is_empty(), "there is no key to ask for");
    }

    #[test]
    fn feedback_form_by_key_click_and_escape() {
        let root = crate::scratch::test_dir("feedback-form");
        std::fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let path = crate::store::records_file(&root);
        let r = json!({"event":"end","agent":"Codex","model":"m","run_id":"old","ts":"2026-12-17T11:59:00Z","cause":"failed","cause_line":"wrong settings"});
        std::fs::write(&path, format!("{r}\n")).unwrap();
        let fake = crate::sign::fake::Fake::of(&root);
        crate::identity::first_person(&root, &*fake).unwrap();
        fake.questions();
        let before = std::fs::read_to_string(&path).unwrap();
        let logs = root.join("logs");
        let mut s = empty_snapshot();
        s.strikes = strike::Strikes::load(&root).unwrap();
        s.view.selected = Some(Pick::Provider("Codex (OpenAI)".into()));
        s.reconcile();
        assert!(render(&s).0.contains("F3"));
        let send = |s: &mut Snapshot, bytes: &[u8]| {
            let mut decoder = keys::Decoder::default();
            for &b in bytes {
                if let Some(k) = decoder.feed(Some(b)) {
                    if let keys::Decoder::Click(x, y) = decoder {
                        s.click(x, y, &logs);
                    } else {
                        s.handle(k, &logs);
                    }
                    errands(s);
                }
            }
        };
        let words = |s: &Snapshot| {
            let frame = render(s).0;
            frame.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        send(&mut s, b"fwrong");
        assert!(render(&s).0.contains("wrong_"));
        // The keyboard is the view's: a key that asks on it is told where.
        fake.terminal(true);
        s.handle(b'\r', &logs);
        assert!(words(&s).contains("Saving..."));
        errands(&mut s);
        let frame = words(&s);
        assert!(
            frame.contains("aeon invalidate old --reason TEXT"),
            "{frame}"
        );
        fake.terminal(false);
        // The person says no.
        fake.fail(Some("the person did not agree"));
        s.handle(b'\r', &logs);
        errands(&mut s);
        assert!(words(&s).contains("the person did not agree"));
        fake.fail(None);
        assert!(fake.questions().is_empty());
        // What was typed is not lost unasked.
        s.handle(keys::ESC, &logs);
        assert!(words(&s).contains("would be lost"));
        s.handle(b'x', &logs);
        assert!(words(&s).contains("Reason: wrong_"));
        s.handle(keys::ESC, &logs);
        s.handle(keys::ESC, &logs);
        assert!(s.view.form.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let y = render(&s)
            .0
            .lines()
            .position(|l| l.contains("Finished old"))
            .unwrap()
            + 1;
        send(&mut s, format!("\x1b[<0;6;{y}M").as_bytes());
        s.size = (22, 12);
        send(&mut s, b"broken\x1b[C");
        assert!(render(&s).0.contains("provider"));
        send(&mut s, b"\r");
        let frame = render(&s).0;
        assert!(
            frame.contains("\x1b[2m") && frame.contains("broken") && frame.contains("left out 1"),
            "{frame}"
        );
        send(&mut s, b"f\r");
        s.size = (80, 24);
        assert!(!s.strikes.has("old"));
        let args = json!({"run_id":"old","by":"m","reason":"wrong","dry_run":false});
        strike::program(&root, "flag", args.as_object().unwrap().clone()).unwrap();
        s.strikes = strike::Strikes::load(&root).unwrap();
        assert!(render(&s).0.contains("1 flag to review"));
        send(&mut s, b"f\x1b[D\r");
        assert!(s.strikes.feedback.pending.is_empty());
        assert!(!s.strikes.has("old"));
        strike::program(&root, "flag", args.as_object().unwrap().clone()).unwrap();
        s.strikes = strike::Strikes::load(&root).unwrap();
        // F8 is off until the switch is on; `f` above never was.
        send(&mut s, b"\x1b[19~\r\r");
        assert!(!s.strikes.has("old"));
        send(&mut s, b"\x1b");
        s.handle(keys::ESC, &logs);
        s.view.selected = Some(Pick::Provider("Codex (OpenAI)".into()));
        s.view.detail = None;
        s.view.actions = true;
        send(&mut s, b"\x1b[19~\r\r");
        assert!(s.strikes.has("old"));
        assert!(s.strikes.feedback.pending.is_empty());
        // A later run that fails the same way is named on the screen.
        let later = json!({"event":"end","agent":"Codex","model":"m","run_id":"later","ts":"2026-12-17T11:59:30Z","cause":"failed","cause_line":"wrong settings"});
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{text}{later}\n")).unwrap();
        s.strikes = strike::Strikes::load(&root).unwrap();
        assert!(render(&s).0.contains("Known problem: wrong"));
    }
}
