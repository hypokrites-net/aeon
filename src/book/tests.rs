// SPDX-License-Identifier: BSD-3-Clause
use super::*;
fn source() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/book/source.json")).unwrap()
}
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "book-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    dir
}
#[test]
fn book_licences() {
    for id in [
        "MIT",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "Apache-2.0",
        "ISC",
        "0BSD",
        "Unlicense",
        "CC0-1.0",
        "CC-BY-4.0",
        "PSF-2.0",
        "Zlib",
    ] {
        licence::verdict(&format!("SPDX-License-Identifier: {id}"), id).unwrap()
    }
    assert!(licence::verdict("", "MIT").is_err());
    assert!(licence::verdict("share-alike", "MIT").is_err());
    assert!(licence::verdict("unknown", "unknown").is_err());
    let mut s = source();
    s["id"] = json!("defects4j");
    assert_eq!(
        licence::gate(&s, &json!({"project":"Chart"}), &BTreeMap::new()).unwrap_err(),
        "Chart"
    );
    assert_eq!(
        licence::gate(&s, &json!({"repo":"pylint-dev/pylint"}), &BTreeMap::new()).unwrap_err(),
        "pylint-dev"
    );
}

#[test]
fn book_import() -> io::Result<()> {
    let tmp = scratch("cache");
    let _guard = crate::bench::Scratch(&tmp);
    let mut s = source();
    let root = tmp.join("swe-live");
    fs::create_dir(&root)?;
    let out = tmp.join("out");
    let denied: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/book/licences.json"))?;
    let mut rows = String::new();
    for i in 0..40 {
        let mut row = s["row"].clone();
        row["id"] = json!(i.to_string());
        if i < 20 {
            row["created_at"] = json!("2026-06-30")
        }
        rows += &format!("{row}\n");
    }
    for (reason, text) in denied.as_object().unwrap() {
        let v = text.as_str().unwrap();
        fs::write(root.join(reason), v)?;
        s["files"][reason] = json!(sha256(v.as_bytes()));
        s["upstream"]["org/app"][reason] = json!({"licence":reason,"spdx":"MIT"});
        rows += &format!(
            "{}\n",
            json!({"task":"bad","id":reason,"repo":"org/app","base_commit":reason})
        );
    }
    rows += &format!(
        "{}\n",
        json!({"task":"missing","id":"missing","repo":"org/app","base_commit":"other"})
    );
    for (k, v) in [("copy", "ISC"), ("items.jsonl", rows.as_str())] {
        fs::write(root.join(k), v)?;
        s["files"][k] = json!(sha256(v.as_bytes()))
    }
    fs::write(root.join("LICENSE"), "MIT")?;
    s["licence_sha256"] = json!(sha256(b"MIT"));
    write(
        &tmp.join("FETCHED.json"),
        &json!([{"id":"swe-live","version":"r1"}]),
    )?;
    let mut plan = json!({"cells":{"reviewer/audit/S1":100},"cutoff":"2026-06-30","seed":10});
    let mut reg = json!({"sources":[s]});
    let m = import(&tmp, &out, &reg, &plan)?;
    for reason in denied
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .chain(["missing"])
    {
        assert_eq!(m["sources"]["swe-live"]["dropped"][reason], 1)
    }
    assert_eq!(m["sources"]["swe-live"]["read"], 49);
    assert_eq!(m["cells"]["reviewer/audit/S1/held-out"]["count"], 16);
    let suite = out.join("book-reviewer-audit-s1.json");
    let bytes = fs::read(&suite)?;
    let tasks = read(&suite)?["tasks"].clone();
    let tasks = tasks.as_array().unwrap();
    assert_eq!(tasks.len(), 64);
    assert!(tasks.iter().any(|t| t["split"] == "fresh"));
    let held = read(&tmp.join("heldout.json"))?;
    for t in tasks {
        assert!(!held.as_array().unwrap().contains(&t["id"]));
        assert_eq!(t["upstream_licence"], "ISC");
        assert_eq!(t["split"] == "fresh", t["item_date"] == "2026-07-01")
    }
    let old = fs::read(out.join("MANIFEST.json"))?;
    import(&tmp, &out, &reg, &plan)?;
    assert_eq!(bytes, fs::read(&suite)?);
    assert_eq!(old, fs::read(out.join("MANIFEST.json"))?);
    assert_eq!(held, read(&tmp.join("heldout.json"))?);
    plan["seed"] = json!(9);
    plan["cells"] = json!({});
    import(&tmp, &out, &reg, &plan)?;
    assert_ne!(held, read(&tmp.join("heldout.json"))?);
    assert!(!suite.exists());
    fs::write(root.join("copy"), "changed")?;
    assert!(
        import(&tmp, &out, &reg, &plan)
            .unwrap_err()
            .to_string()
            .contains("sha256")
    );
    fs::write(root.join("copy"), "ISC")?;
    fs::write(root.join("LICENSE"), "GPL")?;
    reg["sources"][0]["licence_sha256"] = json!(sha256(b"GPL"));
    assert!(
        import(&tmp, &out, &reg, &plan)
            .unwrap_err()
            .to_string()
            .contains("GPL")
    );
    fs::remove_file(root.join("LICENSE"))?;
    assert!(import(&tmp, &out, &reg, &plan).is_err());
    reg["sources"][0]["id"] = json!("apps");
    assert!(
        import(&tmp, &out, &reg, &plan)
            .unwrap_err()
            .to_string()
            .contains("rejected")
    );
    Ok(())
}

#[test]
fn book_scope() {
    for n in 0..=8 {
        let mut r = source()["row"].clone();
        for (i, k) in ["network", "open", "benchmark", "multi_repo"]
            .iter()
            .enumerate()
        {
            r[k] = json!(n >= 2 * i + 2)
        }
        r["oracle"] = json!(n == 1);
        r["area"] = json!(n == 3);
        r["report"] = json!(n == 5);
        if n == 7 {
            r["patch"] = json!(format!("{}+++ b/two.rs\n", string(&r, "patch")))
        }
        let (level, parts) = items::scope(&r);
        assert_eq!(parts.iter().sum::<usize>(), n);
        assert_eq!(level, format!("S{}", 1 + n / 2))
    }
    for (n, v) in [(1, 0), (2, 1), (3, 1), (4, 2), (8, 2), (9, 3)] {
        let patch = (0..n)
            .map(|i| format!("+++ b/{i}/foo\n"))
            .collect::<String>();
        assert_eq!(
            items::scope(&json!({"patch":patch})).1[..2],
            [v, usize::from(n > 1)]
        )
    }
    assert_eq!(stats(30)["below_31"], true);
    assert_eq!(stats(31)["below_31"], false);
    assert_eq!(stats(39)["below_40"], true);
    assert_eq!(stats(40)["below_40"], false)
}
#[test]
fn book_variants() {
    let mut s = source();
    let mut row = s["row"].clone();
    let v = items::expand(&s, &row, 1);
    assert_eq!(v.len(), 2);
    assert_eq!(
        v[0]["defects"],
        json!([{"file":"one.rs","line":9,"kind":"logic"}])
    );
    assert!(string(&v[0], "diff").contains("+x > 0\n-x >= 0"));
    assert_eq!(v[1]["diff"], row["patch"]);
    assert_eq!(v[1]["defects"], json!([]));
    s["id"] = json!("juliet-c");
    row["patch"] = json!(string(&row, "patch").replace("one", "CWE42_bad_good_testcase"));
    row["id"] = json!("bad");
    let text = json!(items::expand(&s, &row, 2)).to_string().to_lowercase();
    for term in ["cwe42", "good", "bad_", "testcase"] {
        assert!(!text.contains(term))
    }
    s["id"] = json!("pages");
    s["roles"] = json!(["ui-docs"]);
    s["answer_check"]["ui-docs"] = json!("computed");
    row["page"] = json!("title");
    row["file"] = json!("a.md");
    let kinds: BTreeSet<_> = (0..100)
        .map(|seed| items::expand(&s, &row, seed)[0]["defects"][0]["kind"].to_string())
        .collect();
    assert_eq!(kinds.len(), 8);
    s["id"] = json!("mutants");
    s["roles"] = json!(["tester"]);
    s["answer_check"]["tester"] = json!("tests");
    row["correct"] = json!("x <= y");
    row["answer"] = json!("check");
    let t = items::expand(&s, &row, 5);
    assert_eq!(t[0]["defect"], "x < y");
    assert_eq!(t[0]["seed"], 5);
}
#[test]
fn book_checks() {
    let mut t = items::expand(&source(), &source()["row"], 1)[0].clone();
    for (line, pass) in [(6, true), (12, true), (13, false), (5, false)] {
        let mut a = t["defects"].clone();
        a[0]["line"] = json!(line);
        assert_eq!(checks::grade(&t, &a).unwrap()["pass"], pass)
    }
    let d = &t["defects"][0];
    assert_eq!(
        checks::grade(&t, &json!([d, d])).unwrap()["findings"]["false_alarms"],
        1
    );
    for (kind, gold, bad) in [
        ("gold-set", json!(["a", "b"]), json!(["a", "c"])),
        ("computed", json!(["a", "b"]), json!(["a"])),
        ("exact", json!(5), json!("5")),
        ("similarity", json!("a b c d e"), json!("a b c d x")),
        (
            "tests",
            json!({"after":true,"before":false,"regression":true}),
            json!({"after":true,"before":true,"regression":true}),
        ),
    ] {
        t = json!({"answer_check":{"kind":kind},"gold":gold,"required":gold});
        assert_eq!(checks::grade(&t, &gold).unwrap()["pass"], true);
        let score = checks::grade(&t, &bad).unwrap();
        assert_eq!(score["pass"], false);
        if kind == "gold-set" {
            assert_eq!(score["f1"], 0.5)
        }
    }
    assert!(!checks::tests(false, false, true));
    assert!(!checks::tests(true, false, false));
    t["answer_check"]["kind"] = json!("external-tests");
    let score = checks::grade(&t, &json!(true)).unwrap();
    assert_eq!(score["status"], "ungradable-here");
    assert!(score["pass"].is_null());
    t["answer_check"]["kind"] = json!("judge");
    assert!(checks::grade(&t, &json!(true)).is_err())
}

#[test]
fn book_bank() -> io::Result<()> {
    let tmp = scratch("bank");
    let _guard = crate::bench::Scratch(&tmp);
    write(&tmp.join("MANIFEST.json"), &json!({"suites":["book-test"]}))?;
    write(
        &tmp.join("book-test.json"),
        &json!({"tasks":[{"id":"x","difficulty":{"human_time":10}},{"id":"y","difficulty":{"human_time":100}}]}),
    )?;
    let mut rows = vec![];
    for i in 0..61 {
        rows.push(json!({"run_id":i.to_string(),"task":if i<30{"x"}else{"y"},"pass":i<30&&i!=0,"usage":{"reasoning_tokens":i+1,"overflow":i==1}}))
    }
    for owner in ["brief", "provider", "harness", "held"] {
        rows.push(json!({"run_id":owner,"task":"x","owner":owner,"pass":false}))
    }
    write(
        &tmp.join("result.json"),
        &json!({"agent":"unit","model":"a","suite":"book-test","attempts":rows}),
    )?;
    let r = difficulty::measure(&tmp, &tmp, None)?;
    assert_eq!(r["items"]["x"]["claim"], "no claim");
    assert_eq!(r["items"]["x"]["failures"], 2);
    assert_eq!(r["items"]["y"]["claim"], "claim");
    assert_eq!(r["items"]["y"]["non_discriminating"], true);
    assert!(r["items"]["y"]["two_pl"]["se_b"].is_number());
    assert!(r["items"]["x"]["rasch"]["b"].as_f64() < r["items"]["y"]["rasch"]["b"].as_f64());
    assert!(
        r["agents"].as_object().unwrap().values().next().unwrap()["horizon_minutes"].is_number()
    );
    let bank = read(&tmp.join("failed.json"))?;
    assert_eq!(bank[0]["id"], "y");
    assert_eq!(bank[1]["attempts"][1]["normalised"], json!(61. / 31.));
    fs::remove_file(tmp.join("result.json"))?;
    difficulty::measure(&tmp, &tmp, None)?;
    assert_eq!(read(&tmp.join("failed.json"))?, bank);
    let mut a = json!({});
    difficulty::usage(&mut a, &json!({"output_tokens":40}), "Claude");
    assert_eq!(a["missing"]["reasoning_tokens"], "included_in_output");
    difficulty::usage(
        &mut a,
        &json!({"payload":{"info":{"total_token_usage":{"reasoning_output_tokens":7}}}}),
        "Codex",
    );
    assert_eq!(a["reasoning_tokens"], 7);
    Ok(())
}
#[test]
fn book_result_and_external_verify() -> io::Result<()> {
    let row=decode(br#"{"instance_id":"one","problem_statement":"change limit","created_at":"2026-02-01","patch":"--- a/app\n+++ b/app\n@@ -1 +1 @@ version\n-old\n+new\n","FAIL_TO_PASS":"[\"a\"]","PASS_TO_PASS":["b"],"language":"python","difficulty":"15 min"}"#,"swe-verified")?;
    let reg: Value = serde_json::from_str(include_str!("../../bench/book/sources.json"))?;
    let tasks = items::expand(&reg["sources"][0], &row, 1);
    assert_eq!(tasks.len(), 5);
    let coder = &tasks[0];
    assert_eq!(coder["difficulty"]["human_time"], "15 min");
    assert_eq!(coder["answer_check"]["kind"], "external-tests");
    assert_eq!(
        tasks[4]["gold"],
        json!(["file:app", "function:version", "test:a"])
    );
    let s = json!({"suite":"book-coder-feature-s2","role":"coder","tasks":[coder]});
    let v = runner::verify(&s)?;
    assert_eq!(v["ok"], false);
    assert_eq!(v["tasks"][0]["status"], "ungradable-here");
    let mut d = json!({"suite_hash":crate::bench::suite_hash(&s),"role":"coder","attempts":[{"task":coder["id"]}]});
    runner::tag(&mut d, &s)?;
    assert_eq!(d["attempts"][0]["item"]["type"], "feature");
    d["suite_hash"] = json!("different");
    assert!(runner::tag(&mut d, &s).is_err());
    Ok(())
}
#[test]
fn book_own() -> io::Result<()> {
    let tmp = scratch("own");
    let _guard = crate::bench::Scratch(&tmp);
    let path = tmp.join("fixture.db");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(r#"CREATE TABLE work_record(task,run_id,agent,model,effort,role,tokens_in,tokens_out,duration_s,result,extra,params,kind);
        INSERT INTO work_record VALUES ('T1','r1','agent','model','high','coder',20,10,1.0,'failed','{"failure_class":"weak-test","owner":"agent"}','{"brief":"fix","tests":["verify"],"files":["lib.rs"]}','run-end');
        INSERT INTO work_record VALUES ('T2','r2','agent','model','high','coder',20,10,1.0,'failed','{"failure_class":"stale-base","owner":"harness"}','{}','run-end');"#).unwrap();
    }
    difficulty::measure(&tmp, &tmp, Some(&path))?;
    let bank = read(&tmp.join("failed.json"))?;
    assert_eq!(bank.as_array().unwrap().len(), 1);
    assert_eq!(bank[0]["source"], "own");
    assert_eq!(bank[0]["scope"], "S1");
    assert_eq!(bank[0]["brief"], "fix");
    assert_eq!(bank[0]["tests"], json!(["verify"]));
    Ok(())
}

#[test]
fn book_json_reads_are_bounded() {
    let dir = crate::bounded::scratch("book-bounded");
    let p = dir.join("plan.json");
    fs::write(&p, "{}").unwrap();
    assert!(read(&p).is_ok());
    fs::write(&p, format!("{{}}{}", " ".repeat(crate::bounded::STATE_MAX as usize))).unwrap();
    let err = read(&p).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    assert!(err.to_string().contains("over"), "{err}");
}
