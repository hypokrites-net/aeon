// SPDX-License-Identifier: BSD-3-Clause
use super::*;

/// A time of 24 December, or of a day in December.
fn on(day: u32, hhmm: &str) -> String {
    format!("2026-12-{day:02}T{hhmm}:00Z")
}
fn t(hhmm: &str) -> String {
    on(24, hhmm)
}
fn time(hhmm: &str) -> Time {
    t(hhmm).parse().unwrap()
}

const RESET: &str = "2026-12-28T00:00:00Z";
const ME: &str = "a-111111";
const WSL: &str = "a-222222";

fn probe(hhmm: &str, used: f64) -> Value {
    json!({"event": "probe", "ts": t(hhmm), "agent": "Codex", "window": "weekly",
        "used_pct": used, "resets_at": RESET, ACCOUNT: "plus"})
}

/// A run of Codex from one time to another.
fn run(id: &str, from: &str, to: &str) -> [Value; 2] {
    let of = |event: &str, at: &str| {
        json!({"event": event, "ts": t(at), "agent": "Codex", "task_id": "T1", "run_id": id,
            OS: ME, ACCOUNT: "plus"})
    };
    [of("start", from), of("end", to)]
}

fn with(mut records: [Value; 2], key: &str, value: Value) -> [Value; 2] {
    for record in &mut records {
        record[key] = value.clone();
    }
    records
}

/// Who created which run: `sly` for Ana, `orc` for Ben.
fn origin(run: &str) -> Option<(String, String)> {
    let who = match run.chars().next()? {
        'a' => ("sly", "Ana"),
        'b' => ("orc", "Ben"),
        _ => return None,
    };
    Some((who.0.into(), who.1.into()))
}

fn called() -> Called {
    let root = crate::scratch::test_dir("usage");
    Called::read(&root, &[])
}

fn accounts_of(records: &[Value]) -> Vec<Value> {
    let doc = document(records, &called(), &origin, time("23:00"));
    doc["accounts"].as_array().unwrap().clone()
}

fn one(records: &[Value]) -> Value {
    let accounts = accounts_of(records);
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    accounts[0].clone()
}

/// What each of them used, rounded, and whether that is an estimate.
fn shares(account: &Value, of: &str) -> Vec<(String, f64, bool)> {
    let rows = account[of].as_array().unwrap().iter();
    rows.map(|r| {
        let name = r["name"].as_str().unwrap_or("-").to_owned();
        let used = (r["used"].as_f64().unwrap() * 100.).round() / 100.;
        (name, used, r["estimate"] == true)
    })
    .collect()
}

fn share(name: &str, used: f64, estimate: bool) -> (String, f64, bool) {
    (name.into(), used, estimate)
}

#[test]
fn a_run_alone_between_two_readings_used_what_the_account_lost() {
    let records = [
        vec![
            probe("08:00", 10.),
            probe("10:00", 12.),
            probe("11:00", 17.),
        ],
        run("a1", "10:00", "11:00").to_vec(),
        vec![probe("12:00", 18.), probe("13:00", 25.)],
        run("b1", "12:00", "13:00").to_vec(),
    ]
    .concat();
    let account = one(&records);
    assert_eq!(
        (&account["agent"], &account[ACCOUNT]),
        (&json!("Codex"), &json!("plus"))
    );
    let people = [share("Ben", 7., false), share("Ana", 5., false)];
    assert_eq!(shares(&account, "people"), people);
    let orchestrators = [share("orc", 7., false), share("sly", 5., false)];
    assert_eq!(shares(&account, "orchestrators"), orchestrators);
    assert_eq!(shares(&account, "os_accounts"), [share(ME, 12., false)]);
    // Ten before the first reading, two and one while nobody worked here.
    assert_eq!(
        (account["outside_aeon"].as_f64(), account["used"].as_f64()),
        (Some(13.), Some(25.))
    );
    assert_eq!(account["estimate"], false);
    let text = text(&json!({"accounts": [account]}));
    let line = |start: &str| {
        text.lines()
            .find(|l| l.trim().starts_with(start))
            .unwrap_or("")
    };
    assert!(
        text.starts_with("Codex (plus): 25.0% used since 2026-12-21 00:00 UTC"),
        "{text}"
    );
    assert!(
        line("person").contains("Ben") && line("person").contains("7.0%"),
        "{text}"
    );
    assert!(line("outside Aeon").contains("13.0%"), "{text}");
    assert!(!text.contains("estimate"), "{text}");
}

#[test]
fn runs_at_once_share_by_their_minutes_and_it_says_estimate() {
    let records = [
        vec![probe("10:00", 0.), probe("11:00", 8.)],
        run("a1", "10:00", "11:00").to_vec(),
        run("b1", "10:30", "10:50").to_vec(),
    ]
    .concat();
    let account = one(&records);
    let people = [share("Ana", 6., true), share("Ben", 2., true)];
    assert_eq!(shares(&account, "people"), people);
    assert_eq!(account["outside_aeon"], 0.);
    assert!(text(&json!({"accounts": [account]})).contains("estimate"));
    // Nobody read when it began and ended: that is an estimate as well.
    let sparse = [
        vec![probe("09:00", 0.), probe("12:00", 8.)],
        run("a1", "10:00", "11:00").to_vec(),
    ]
    .concat();
    assert_eq!(shares(&one(&sparse), "people"), [share("Ana", 8., true)]);
}

/// Aeon reads the account when a run begins and ends, and orchestrators may
/// write such figures down themselves.
#[test]
fn what_a_run_measured_is_its_own_also_beside_others() {
    let readings = vec![probe("10:00", 0.), probe("11:00", 9.)];
    let mut said = run("a1", "10:00", "11:00");
    said[1]["quota_pct"] = 6.into();
    let records = [
        readings.clone(),
        said.to_vec(),
        run("b1", "10:00", "11:00").to_vec(),
    ]
    .concat();
    // The rest is by minutes, among those who said nothing.
    let people = [share("Ana", 6., false), share("Ben", 3., true)];
    assert_eq!(shares(&one(&records), "people"), people);
    // Of another window it says nothing about this one.
    said[1]["window"] = "5h".into();
    let records = [
        readings,
        said.to_vec(),
        run("b1", "10:00", "11:00").to_vec(),
    ]
    .concat();
    let people = [share("Ana", 4.5, true), share("Ben", 4.5, true)];
    assert_eq!(shares(&one(&records), "people"), people);

    let mut own = run("a1", "10:00", "10:30");
    own[1]["quota_before_pct"] = 20.into();
    own[1]["quota_after_pct"] = 24.into();
    let quota = |hhmm: &str, used: f64| quota(hhmm, hhmm, used);
    let records = [
        vec![probe("09:00", 10.), probe("12:00", 40.)],
        own.to_vec(),
        run("b1", "11:00", "11:30").to_vec(),
        vec![quota("11:00", 30.), quota("11:30", 33.)],
    ]
    .concat();
    let account = one(&records);
    let people = [share("Ana", 4., false), share("Ben", 3., false)];
    assert_eq!(shares(&account, "people"), people);
    assert_eq!(account["outside_aeon"], 33.);
}

/// What a run took down of the account, read at `seen`, as Aeon writes it.
fn quota(hhmm: &str, seen: &str, used: f64) -> Value {
    json!({"event": "quota", "ts": t(hhmm), "agent": "Codex", "run_id": "b1", "phase": "before",
        ACCOUNT: "plus", "windows": [{"window": "weekly", "agent": "Codex", "used_pct": used,
        "resets_at": RESET, "observed_at": t(seen), "source": "rollout", "reading_id": "x"}]})
}

/// Codex and Claude say their share only while they work: what is known when
/// a run begins may be from hours before.
#[test]
fn an_old_figure_at_the_start_of_a_run_makes_an_estimate() {
    let records = [
        vec![
            probe("08:00", 20.),
            quota("12:00", "08:00", 20.),
            quota("13:00", "13:00", 38.),
        ],
        run("b1", "12:00", "13:00").to_vec(),
    ]
    .concat();
    assert_eq!(shares(&one(&records), "people"), [share("Ben", 18., true)]);
}

/// Somebody else's run may never get an end, and one may be started twice.
#[test]
fn a_run_whose_time_is_not_known_well_is_no_measure() {
    let [mut never, _] = run("a1", "10:00", "11:00");
    never["ts"] = on(22, "10:00").into();
    let records = vec![never, probe("10:00", 0.), probe("11:00", 5.)];
    let account = one(&records);
    assert_eq!(
        (account["outside_aeon"].as_f64(), &account["newer"]),
        (Some(5.), &json!(0))
    );
    // One of today is taken to work still, and only that.
    let [open, _] = run("a1", "10:00", "11:00");
    let records = vec![open, probe("10:00", 0.), probe("11:00", 5.)];
    assert_eq!(shares(&one(&records), "people"), [share("Ana", 5., true)]);

    let mut twice = run("a1", "10:00", "12:00");
    twice[1]["duration_s"] = 1800.into();
    let readings = vec![probe("10:00", 0.), probe("11:00", 4.), probe("12:00", 5.)];
    let account = one(&[readings, twice.to_vec()].concat());
    assert_eq!(shares(&account, "people"), [share("Ana", 5., true)]);
    assert_eq!(account["people"][0]["minutes"], 30.);
}

/// What a run says it used, it may have used before the week began.
#[test]
fn a_run_from_before_the_reset_says_nothing_about_this_week() {
    let mut across = run("a1", "10:00", "11:00");
    across[0]["ts"] = on(20, "23:00").into();
    across[1]["ts"] = on(21, "01:00").into();
    across[1]["quota_pct"] = 30.into();
    let mut first = probe("01:00", 2.);
    first["ts"] = on(21, "01:00").into();
    let records = [across.to_vec(), vec![first, probe("10:00", 40.)]].concat();
    let account = one(&records);
    assert_eq!(shares(&account, "people"), [share("Ana", 2., false)]);
    assert_eq!(account["outside_aeon"], 38.);
}

#[test]
fn a_run_without_a_signature_and_one_that_is_open_are_said_so() {
    let [open, _] = run("x", "10:00", "11:00");
    let mut lost = run("y", "08:00", "10:30");
    lost[1]["reason"] = crate::ledger::own::LOST.into();
    let records = [
        vec![
            probe("09:00", 0.),
            probe("10:00", 1.),
            probe("12:00", 5.),
            open,
        ],
        lost.to_vec(),
    ]
    .concat();
    let account = one(&records);
    assert_eq!(account["newer"], 1);
    // When a lost run ended is not known: nothing is counted to it.
    assert_eq!(shares(&account, "people"), [share("-", 4., true)]);
    assert_eq!(account["outside_aeon"], 1.);
    let text = text(&json!({"accounts": [account]}));
    assert!(
        text.contains("not said") && text.contains("1 run worked after that reading"),
        "{text}"
    );
}

#[test]
fn a_new_week_begins_at_nothing_and_an_old_account_is_left_out() {
    let mut old = probe("09:00", 90.);
    old["ts"] = on(20, "09:00").into();
    old["resets_at"] = "2026-12-21T00:00:00Z".into();
    // Nor does one that the provider ended early.
    let mut early = probe("09:00", 80.);
    early["ts"] = on(22, "09:00").into();
    early["resets_at"] = "2026-12-26T00:00:00Z".into();
    let records = [
        vec![old.clone(), early, probe("10:00", 3.)],
        run("a1", "09:00", "10:00").to_vec(),
    ];
    let account = one(&records.concat());
    assert_eq!(account["used"], 3.);
    assert_eq!(shares(&account, "people"), [share("Ana", 3., true)]);
    let mut older = old;
    older["resets_at"] = "2026-12-16T00:00:00Z".into();
    older["ts"] = on(15, "09:00").into();
    assert_eq!(accounts_of(&[older]), Vec::<Value>::new());
    assert!(text(&json!({"accounts": []})).contains("aeon quota"));
    assert!(text(&Value::Null).contains("aeon quota"));
}

/// A lower figure later is a correction: nothing was given back.
#[test]
fn a_figure_that_falls_is_not_counted_twice() {
    let work = |from: &str, to: &str| Work {
        from: time(from),
        to: time(to),
        ..Work::default()
    };
    let knots = [("08:00", 0.), ("09:00", 6.), ("10:00", 4.), ("11:00", 9.)];
    let knots = knots.map(|(at, used)| (time(at), used));
    let all = [work("08:00", "09:00"), work("10:00", "11:00")];
    let (shares, outside) = split(&knots, &all);
    let used: Vec<_> = shares.iter().map(|s| s.used).collect();
    assert_eq!((used, outside), (vec![4., 5.], 0.));
    // Two readings at one time, in any order.
    let knots = [("10:00", 9.), ("08:00", 0.), ("10:00", 7.), ("11:00", 9.)];
    let knots = knots.map(|(at, used)| (time(at), used));
    assert_eq!(split(&knots, &[work("08:00", "10:00")]).0[0].used, 9.);
}

#[test]
fn two_accounts_are_two_and_paired_system_accounts_are_one() {
    let team = |mut record: Value| {
        record[ACCOUNT] = "team".into();
        record
    };
    let records = [
        vec![
            probe("10:00", 0.),
            probe("11:00", 5.),
            team(probe("10:00", 50.)),
            team(probe("11:00", 52.)),
        ],
        run("a1", "10:00", "11:00").to_vec(),
        run("b1", "10:00", "11:00").map(team).to_vec(),
        // From before accounts had marks.
        run("a0", "10:00", "11:00")
            .map(|mut r| {
                r.as_object_mut().unwrap().remove(ACCOUNT);
                r
            })
            .to_vec(),
    ]
    .concat();
    // records.db does not say whose its readings are.
    let mut stored = probe("10:30", 90.);
    stored["reading_id"] = "x".into();
    stored.as_object_mut().unwrap().remove(ACCOUNT);
    let records = [records, vec![stored]].concat();
    let accounts = accounts_of(&records);
    let got: Vec<_> = accounts
        .iter()
        .map(|a| (a[ACCOUNT].as_str().unwrap_or("-"), shares(a, "people")))
        .collect();
    let want = [
        ("plus", vec![share("Ana", 5., false)]),
        ("team", vec![share("Ben", 2., false)]),
    ];
    assert_eq!(got, want);

    // An account of a month ago is no second one.
    let [mut old, _] = run("a9", "10:00", "11:00");
    old["ts"] = "2026-11-20T10:00:00Z".into();
    old[ACCOUNT] = "former".into();
    let mut end = old.clone();
    end["event"] = "end".into();
    let mut nameless = probe("11:00", 5.);
    nameless.as_object_mut().unwrap().remove(ACCOUNT);
    let now = vec![old, end, probe("10:00", 0.), nameless];
    let records = [now, run("a1", "10:00", "11:00").to_vec()].concat();
    assert_eq!(shares(&one(&records), "people"), [share("Ana", 5., false)]);

    // One name is that of all the others, too.
    let mut before = probe("09:00", 1.);
    before.as_object_mut().unwrap().remove(ACCOUNT);
    let records = [
        vec![before, probe("10:00", 2.)],
        run("a1", "09:00", "10:00").to_vec(),
    ];
    assert_eq!(
        shares(&one(&records.concat()), "people"),
        [share("Ana", 1., false)]
    );

    let root = crate::scratch::test_dir("usage-pair");
    let config = crate::store::config(&root, "accounts.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, json!({"same": [ME, WSL]}).to_string()).unwrap();
    let wsl = with(run("b1", "11:00", "12:00"), OS, WSL.into());
    let records = [
        vec![probe("10:00", 0.), probe("11:00", 2.), probe("12:00", 5.)],
        run("a1", "10:00", "11:00").to_vec(),
        wsl.to_vec(),
    ]
    .concat();
    let two = [share(WSL, 3., false), share(ME, 2., false)];
    assert_eq!(shares(&one(&records), "os_accounts"), two);
    let doc = document(&records, &Called::read(&root, &[]), &origin, time("23:00"));
    assert_eq!(
        shares(&doc["accounts"][0], "os_accounts"),
        [share(ME, 5., false)]
    );
}

#[test]
fn money_is_split_by_what_each_run_cost() {
    let balance = |hhmm: &str, usd: f64, note: &str| {
        json!({"event": "balance", "ts": t(hhmm), "agent": "OpenRouter", "usd_remaining": usd,
            "note": note, ACCOUNT: "credits"})
    };
    let glm = |id: &str, from: &str, to: &str| with(run(id, from, to), "agent", "GLM-OR".into());
    let mut paid = glm("a1", "10:00", "11:00");
    paid[1]["cost_usd"] = json!(1.5);
    let records = [
        vec![
            balance("08:00", 3., "deposit"),
            balance("09:00", 20., "opening"),
        ],
        paid.to_vec(),
        glm("b1", "12:00", "13:00").to_vec(),
        vec![
            balance("11:00", 18., ""),
            balance("12:00", 17.5, ""),
            balance("13:00", 17.25, ""),
        ],
    ]
    .concat();
    let account = one(&records);
    assert_eq!(
        (&account["unit"], &account[ACCOUNT]),
        (&json!("usd"), &json!("credits"))
    );
    let people = [share("Ana", 1.5, false), share("Ben", 0.25, false)];
    assert_eq!(shares(&account, "people"), people);
    // Half a dollar more than it cost, and half while nothing ran.
    assert_eq!(
        (account["outside_aeon"].as_f64(), account["used"].as_f64()),
        (Some(1.), Some(2.75))
    );
    assert!(text(&json!({"accounts": [account]})).contains("$1.50"));
    // A run costs what it says, also before the balance shows it.
    let records = [vec![balance("09:00", 20., "opening")], paid.to_vec()].concat();
    let account = one(&records);
    assert_eq!(shares(&account, "people"), [share("Ana", 1.5, false)]);
    assert_eq!(account["outside_aeon"], 0.);
}

/// Some sign by an address. It stands where they signed, and not here.
#[test]
fn no_address_is_in_the_report() {
    let address = |_: &str| Some(("sly".to_owned(), "ada@example.com".to_owned()));
    let mut runs = run("a1", "10:00", "11:00");
    runs[0][ACCOUNT] = "ada@example.com".into();
    runs[1][OS] = "ada".into();
    let records = [vec![probe("10:00", 0.), probe("11:00", 5.)], runs.to_vec()].concat();
    let doc = document(&records, &called(), &address, time("23:00"));
    let all = doc.to_string() + &text(&doc);
    assert!(
        !all.contains("ada") && all.contains("named by an address (1)"),
        "{all}"
    );
}

/// From the files of a state dir to the text, as the command shows it.
#[test]
fn the_command_reads_the_ledger() {
    let root = crate::scratch::test_dir("usage-command");
    let readings = vec![probe("10:00", 2.), probe("11:00", 5.)];
    for record in [readings, run("a1", "10:00", "11:00").to_vec()].concat() {
        crate::store::record::append(&root, record.as_object().unwrap().clone()).unwrap();
    }
    let day = NaiveDate::from_ymd_opt(2026, 12, 24);
    let text = super::super::render("usage", &root, day, super::super::Format::Default).unwrap();
    assert!(text.starts_with("Codex (plus): 5.0% used"), "{text}");
    // The account got another name since, which the record of the tool tells.
    let tool = |name: &str, hhmm: &str| {
        json!({"event": "tool", "ts": t(hhmm), "tool": "codex", OS: ME, "account_mark": "p-123456",
            ACCOUNT: name, "change": ["nickname"]})
    };
    let lines = [tool("plus", "09:00"), tool("main", "12:00")].map(|r| format!("{r}\n"));
    std::fs::write(
        crate::store::ledger_dir(&root).join("tools.jsonl"),
        lines.concat(),
    )
    .unwrap();
    let config = crate::store::config(&root, "accounts.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let names =
        json!({"names": [{"tool": "codex", "os_account": ME, "mark": "p-123456", "name": "main"}]});
    std::fs::write(config, names.to_string()).unwrap();
    let text = super::super::render("usage", &root, day, super::super::Format::Default).unwrap();
    assert!(text.starts_with("Codex (main): 5.0% used"), "{text}");
    // A day that is not over is reported as far as it went.
    let today = UsageReport
        .data(&root, Some(crate::clock::today()))
        .unwrap();
    let until = parse_time(today["generated_for"].as_str().unwrap()).unwrap();
    assert!(until <= crate::clock::now(), "{until}");
    // Of the day before there is nothing yet.
    let day = NaiveDate::from_ymd_opt(2026, 12, 23);
    let doc = UsageReport.data(&root, day).unwrap();
    assert_eq!(doc["accounts"], json!([]));
    let one = crate::host::with(&root, Some("no host"), || UsageReport.data(&root, None));
    assert!(one.unwrap_err().contains("--host"));
}
