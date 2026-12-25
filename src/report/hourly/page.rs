// SPDX-License-Identifier: BSD-3-Clause
//! The page of the hourly report.
use super::truthy;
use crate::agents::metered;
use crate::report::page::{esc, head};
use serde_json::Value;

fn cell(row: &Value, key: &str) -> String {
    match &row[key] {
        Value::String(text) if !matches!(text.trim(), "" | "-") => return esc(text),
        Value::Number(n) if key == "balance_usd" => {
            return format!("${:.2}", n.as_f64().unwrap().max(0.));
        }
        Value::Number(n) => return n.to_string(),
        Value::Bool(b) => return b.to_string(),
        _ => {}
    }
    let reason = match key {
        "rating" => "no scored verdicts",
        "balance_usd" => "no balance reading",
        "usd" => "no recorded cost",
        "headline" => "no headline in reports/notes.md",
        "commits" | "lines_added" | "lines_removed" | "coded_lines" => "no git figures",
        "per_task" => "requires spend and landed tasks",
        "usd_per_line" => "requires cost and landed lines",
        _ => "not recorded in the report",
    };
    format!("not available ({reason})")
}

fn fields(h: &mut String, row: &Value, keys: &[&str]) {
    h.push_str("<dl>");
    for key in keys {
        h.push_str(&format!("<dt>{key}</dt><dd>{}</dd>", cell(row, key)));
    }
    h.push_str("</dl>");
}

/// Rows are either an array of records or a map keyed by agent.
fn table(h: &mut String, rows: &Value, keys: &[&str], empty: &str) {
    if !truthy(rows) {
        h.push_str(&format!("<p>{empty}</p>"));
        return;
    }
    h.push_str("<table><tr>");
    for key in keys {
        h.push_str(&format!("<th>{key}</th>"));
    }
    h.push_str("</tr>");
    let mut render = |agent: Option<&str>, row: &Value| {
        h.push_str("<tr>");
        for &key in keys {
            let text = match (key, agent) {
                ("agent", Some(name)) if !matches!(name.trim(), "" | "-") => esc(name),
                _ => cell(row, key),
            };
            h.push_str(&format!("<td>{text}</td>"));
        }
        h.push_str("</tr>");
    };
    if let Some(map) = rows.as_object() {
        for (name, row) in map {
            render(Some(name), row);
        }
    } else if let Some(list) = rows.as_array() {
        for row in list {
            render(None, row);
        }
    }
    h.push_str("</table>");
}

fn usage_table(h: &mut String, agents: &Value) {
    let Some(rows) = agents.as_object().filter(|m| !m.is_empty()) else {
        h.push_str("<p>not available (no pacing readings this week)</p>");
        return;
    };
    h.push_str("<table><tr><th>Agent provider</th><th>Balance</th><th>Pace</th><th>Spend/day</th><th>ETA</th><th>Use</th><th>ts</th><th>pct</th><th>t</th></tr>");
    for (name, row) in rows {
        // Pay as you go has no week to keep pace with; the JSON keeps its rating.
        let paid = metered(name);
        h.push_str(&format!("<tr><td>{}</td>", esc(name)));
        for key in ["balance", "pace", "daily", "eta", "spend", "ts", "pct", "t"] {
            let value = if row[key].is_null() || paid && key == "pace" {
                "–".into()
            } else {
                cell(row, key)
            };
            h.push_str(&format!("<td>{value}</td>"));
        }
        h.push_str("</tr>");
        if let Some(models) = row["models"].as_object() {
            for (model, m) in models {
                h.push_str(&format!(
                    "<tr><td>&emsp;{}</td><td>–</td><td>{}</td><td>{}</td>\
                     <td>–</td><td>{}</td><td colspan=\"3\"></td></tr>",
                    esc(model),
                    if paid { "–".into() } else { cell(m, "pace") },
                    cell(m, "daily"),
                    cell(m, "spend")
                ));
            }
        }
    }
    h.push_str("</table>");
}

pub(super) fn html(d: &Value) -> Option<String> {
    let mut h = head("Productivity Monitor");
    h += &format!(
        "<h1>Productivity Monitor</h1><p>{}</p>",
        cell(d, "generated_for")
    );
    for (key, title) in [
        ("cover", "Cover (24 hours)"),
        ("weekly", "Weekly"),
        ("by_agent", "By agent (24 hours)"),
        ("value", "Value"),
        ("pacing", "Pacing"),
        ("ledger", "Ledger"),
        ("needs_you", "Needs you"),
    ] {
        let section = d.get(key).filter(|v| v.is_object())?;
        h += &format!("<section id=\"{key}\"><h2>{title}</h2>");
        if !section["stale_since"].is_null() {
            h += &format!(
                "<p>stale_since: {}. Data not available (missing {}).</p>",
                cell(section, "stale_since"),
                cell(section, "missing")
            );
            // Unread sources can leave zero-filled summaries. Value combines
            // independent sources, so its committed costs may still be known.
            if key != "value" {
                h += "</section>";
                continue;
            }
        }
        match key {
            "cover" | "weekly" => {
                if key == "cover" {
                    fields(&mut h, section, &["date", "headline"]);
                    if truthy(&section["flags"]) {
                        table(&mut h, &section["flags"], &["ts", "agent", "flag"], "");
                    }
                    if truthy(&section["unreviewed"]) {
                        h += "<h3 class=\"red\">Finished, unreviewed</h3>";
                        table(
                            &mut h,
                            &section["unreviewed"],
                            &["ts", "agent", "task", "run_id", "hours"],
                            "",
                        );
                    }
                }
                fields(
                    &mut h,
                    section,
                    &[
                        "since",
                        "until",
                        "tasks_landed",
                        "tasks_failed",
                        "rating",
                        "rating_count",
                        "usd",
                        "balance_usd",
                        "agent_s",
                        "commits",
                        "lines_added",
                        "lines_removed",
                    ],
                );
                if let Some(line) = crate::strike::line(&section["left_out"]) {
                    h += &format!("<p>{}</p>", esc(&line));
                }
            }
            "by_agent" => {
                table(
                    &mut h,
                    &section["rows"],
                    &[
                        "agent",
                        "runs",
                        "landed",
                        "failed",
                        "blocked",
                        "rating",
                        "usd",
                        "agent_s",
                        "commits",
                        "lines_added",
                        "lines_removed",
                        "coded_lines",
                    ],
                    "not available (no agent activity recorded)",
                );
                for row in section["rows"].as_array().into_iter().flatten() {
                    if let Some(line) = crate::strike::line(&row["left_out"]) {
                        h += &format!("<p>{} {}</p>", cell(row, "agent"), esc(&line));
                    }
                }
            }
            "value" => {
                fields(&mut h, section, &["market_l_per_10c", "market_per_line"]);
                fields(
                    &mut h,
                    &section["committed"],
                    &["used", "budget", "per_task"],
                );
            }
            "pacing" => usage_table(&mut h, &section["agents"]),
            "ledger" => {
                let figures = &section["figures"];
                fields(&mut h, figures, &["market_l_per_10c", "market_per_line"]);
                table(
                    &mut h,
                    &figures["agents"],
                    &[
                        "agent",
                        "landings",
                        "usd",
                        "lines",
                        "usd_per_line",
                        "l_per_10c",
                        "value",
                    ],
                    "not available (no ledger entries)",
                );
            }
            "needs_you" => table(
                &mut h,
                &section["items"],
                &["code", "repo", "item"],
                "No items need your attention.",
            ),
            _ => unreachable!(),
        }
        h += "</section>";
    }
    Some(h + "</body></html>\n")
}

#[cfg(test)]
mod tests {
    use super::super::{Hourly, document_with, parse_time};
    use super::*;
    use crate::report::Report;
    use crate::report::figures::usage_rows;
    use chrono::Duration;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    #[test]
    fn hourly_html_renders_figures_and_escapes_notes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly");
        let mut d = document_with(
            &root,
            "2026-12-17".parse().unwrap(),
            parse_time("2026-12-17T18:00:00Z").unwrap(),
            &[],
        )
        .unwrap();
        d["needs_you"]["items"] = json!([{"code":"A","repo":"x","item":"<script>&"}]);
        d["cover"]["rating"] = Value::Null;
        d["cover"]["rating_count"] = json!(0);
        d["cover"]["balance_usd"] = json!("-");
        d["ledger"] = json!({"stale_since":null, "figures":{
            "market_per_line":0.0123, "agents":{"A&B":{"landings":17}}
        }});
        d["value"] = json!({"stale_since":null, "committed":{"budget":42}});
        let h = Hourly.html(&d).unwrap();
        assert!(h.starts_with("<!DOCTYPE html>"));
        assert!(h.contains("&lt;script&gt;&amp;") && !h.contains("<script"));
        assert!(h.contains("Codex") && h.contains("2026-12-17T18:00:00Z"));
        assert!(h.contains("not available (no scored verdicts)"));
        assert!(h.contains("not available (no balance reading)"));
        assert!(h.contains("<td>A&amp;B</td><td>17</td>"));
        assert!(h.contains("<dt>budget</dt><dd>42</dd>"));
        assert!(!h.contains("stale_since"));
        assert!(!h.contains(">-<"));
        assert_eq!(h.matches("<section ").count(), 7);
    }

    #[test]
    fn metered_report_uses_deposit_history_and_escapes_model_labels() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly");
        let d = document_with(
            &root,
            "2026-12-17".parse().unwrap(),
            parse_time("2026-12-17T18:00:00Z").unwrap(),
            &[],
        )
        .unwrap();
        let row = &d["pacing"]["agents"]["DeepSeek-OR"];
        assert_eq!(row["balance_usd"], 38.25);
        assert_eq!(row["daily"], "$0.17/day");
        assert_eq!(row["eta"], "ETA Tue 29 Dec");
        assert_eq!(row["pace"], "behind");
        assert!(!d["pacing"].to_string().contains("OpenRouter"));
        assert!(
            d["by_agent_7d"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["agent"] == "DeepSeek-OR" && r["balance_usd"] == 38.25)
        );
        let html = Hourly.html(&d).unwrap();
        assert!(
            html.contains("$38.25")
                && html.contains("$0.17/day")
                && html.contains("ETA Tue 29 Dec")
        );
        assert!(html.contains("gpt-6.3-astra·?"));
        // Pay as you go: no pace, neither for the agent nor for its models.
        let mut table = String::new();
        let mut row = row.clone();
        row["models"] = json!({"m·high": {"pace": "ahead", "daily": "$1.00/day"}});
        let plan = json!({"balance": "60%", "pace": "behind"});
        usage_table(&mut table, &json!({"Codex": plan, "DeepSeek-OR": row}));
        assert!(table.contains("<td>60%</td><td>behind</td>"), "{table}");
        assert!(table.contains("<td>$38.25</td><td>–</td><td>$0.17/day</td>"));
        assert!(table.contains("m·high</td><td>–</td><td>–</td><td>$1.00/day</td>"));
        assert!(html.contains("<dt>balance_usd</dt><dd>$38.25</dd>"));
        let now = parse_time("2026-12-17T12:00:00Z").unwrap();
        let agents = usage_rows(
            &[
                json!({"event":"balance","ts":"2026-12-14T00:00:00Z","usd_remaining":51,"note":"deposit"}),
                json!({"event":"end","agent":"GLM-OR","model":"<model>","effort":"high","cost_usd":7,"run_id":"c","ts":"2026-12-17T10:00:00Z"}),
                json!({"event":"balance","agent":"GLM-OR","usd_remaining":44,"ts":"2026-12-17T11:00:00Z"}),
            ],
            now - Duration::weeks(1),
            now,
            &[],
        );
        assert_eq!(
            agents["GLM-OR"]["models"]["<model>·high"]["usd_per_day"],
            2.
        );
        let mut html = String::new();
        usage_table(&mut html, &Value::Object(agents));
        assert!(html.contains("&lt;model&gt;·high") && html.contains("ETA Fri 8 Jan"));
        // A figure with a later failed probe never reads as a fresh one.
        let read = [
            json!({"event":"probe","agent":"Grok","window":"weekly","used_pct":3,"resets_at":"2026-12-21T00:00:00Z","ts":"2026-12-17T10:00:00Z"}),
            json!({"event":"probe","agent":"Grok","window":"weekly","failed":"refused","ts":"2026-12-17T11:00:00Z"}),
            json!({"event":"task-end","agent":"Grok","pacing":{"pct":3,"t":1},"ts":"2026-12-17T11:00:00Z"}),
        ];
        let of = |retired: &[&str]| usage_rows(&read, now - Duration::weeks(1), now, retired);
        assert!(of(&["grok"]).is_empty());
        let agents = of(&[]);
        let grok = &agents["Grok"];
        assert_eq!(grok["balance"], "97% (read 2h ago, probe failed)");
        assert_eq!(grok["probe_failed_at"], "2026-12-17T11:00:00+00:00");
        // The rows per agent carry the mark as well.
        let root = crate::scratch::test_dir("hourly-mark");
        fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let records = [
            json!({"event":"balance","agent":"OpenRouter","ts":"2026-12-14T00:00:00Z","usd_remaining":51,"note":"opening"}),
            json!({"event":"end","agent":"GLM-OR","cost_usd":7,"run_id":"c","ts":"2026-12-17T10:00:00Z"}),
            json!({"event":"probe","agent":"OpenRouter","window":"weekly","failed":"refused","ts":"2026-12-17T11:00:00Z"}),
        ];
        let text: String = records.iter().map(|r| format!("{r}\n")).collect();
        fs::write(crate::store::records_file(&root), text).unwrap();
        let d = document_with(&root, now.date_naive(), now, &[]).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let rows = d["by_agent_7d"]["rows"].as_array().unwrap();
        let glm = rows.iter().find(|r| r["agent"] == "GLM-OR").unwrap();
        assert_eq!(glm["balance_usd"], 51.);
        assert_eq!(glm["probe_failed_at"], "2026-12-17T11:00:00+00:00");
    }

    #[test]
    fn hourly_html_marks_every_stale_section() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly/absent");
        let d = document_with(
            &root,
            "2026-12-17".parse().unwrap(),
            parse_time("2026-12-17T18:00:00Z").unwrap(),
            &[],
        )
        .unwrap();
        let h = Hourly.html(&d).unwrap();
        for key in [
            "cover",
            "weekly",
            "by_agent",
            "value",
            "pacing",
            "ledger",
            "needs_you",
        ] {
            let start = format!("<section id=\"{key}\">");
            let section = h
                .split_once(&start)
                .unwrap()
                .1
                .split_once("</section>")
                .unwrap()
                .0;
            assert!(section.contains("stale_since: 2026-12-17T18:00:00Z"));
            assert!(section.contains("not available"));
            assert!(section.contains(d[key]["missing"].as_str().unwrap()));
        }
    }
}
