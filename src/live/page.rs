// SPDX-License-Identifier: BSD-3-Clause
//! The ledger as a page of the classic view: who writes to it from which
//! host, whose keys signed there, and the newest records with who signed them.
use super::{
    Snapshot,
    board::{host_name, since, writer_name},
    keys::{Act, scrolled},
    panes::{self, indented},
    writers::{Entry, Use},
};
use crate::words::{gigabytes, largest};
use std::cmp::Reverse;

/// The newest records that are listed.
const LISTED: usize = 100;
/// The widest a name's column gets.
const NAME: usize = 32;
/// Where the keys and the records begin, behind their figures.
const KEY: usize = 15;
const RECORD: usize = 8;

impl Snapshot {
    /// The page does nothing but scroll and close. False: the key is not its.
    pub(super) fn page_key(&mut self, act: Option<Act>) -> bool {
        let Some(at) = self.view.page.filter(|_| self.view.help.is_none()) else {
            return false;
        };
        self.view.page = match act {
            Some(Act::Quit | Act::Leave | Act::Help) => return false,
            Some(Act::Ledger | Act::Back | Act::Details) => None,
            _ => {
                let height = usize::from(self.rows()).max(1);
                Some(scrolled(act, at, self.page().len(), height))
            }
        };
        true
    }

    /// Its lines, as wide as the screen.
    pub(super) fn page(&self) -> Vec<String> {
        let width = panes::width(self.size);
        let ledger = &self.ledger;
        if ledger.files == 0 {
            return vec!["Ledger  reading...".into()];
        }
        let mut out = Vec::new();
        let head = self.ledger_words().into_iter().next().unwrap_or_default();
        indented(&mut out, &format!("Ledger  {head}"), 0, width);
        if let Some(line) = &self.sealed {
            indented(&mut out, line, 0, width);
        }
        out.push(String::new());

        let mut hosts: Vec<_> = ledger.hosts.iter().collect();
        hosts.sort_by_key(|(_, h)| Reverse(h.usage.last));
        let mut rows = Vec::new();
        for (id, host) in &hosts {
            rows.push((host_name(id), &host.usage));
            let mut writers: Vec<_> = host.writers.iter().collect();
            writers.sort_by_key(|(_, w)| Reverse(w.usage.last));
            rows.extend(
                writers
                    .into_iter()
                    .map(|(agent, w)| (format!("  {}", writer_name(agent)), &w.usage)),
            );
        }
        let name = rows.iter().map(|(name, _)| name.chars().count());
        let name = name.max().unwrap_or(0).clamp(11, NAME);
        out.push(format!(
            "{:<name$}  STATE    /MIN  RECORDS    SIZE  LAST  SIGNED BY",
            "HOST, AGENT"
        ));
        out.extend(
            rows.iter()
                .map(|(who, usage)| panes::cut(&self.writer_line(who, usage, name), width)),
        );

        out.push(String::new());
        out.push("RECORDS  LAST  KEYS THAT SIGNED".into());
        let mut all = Use::default();
        hosts.iter().for_each(|(_, h)| all.join(&h.usage));
        let keys = all.signers();
        if keys.is_empty() {
            out.push(format!("{:KEY$}none yet", ""));
        }
        for (print, key) in keys {
            let last = key.last.map_or("-".into(), |t| largest(since(self.now, t)));
            let line = ledger.signer(print).line(true);
            let at = out.len();
            indented(&mut out, &line, KEY, width);
            let first = out[at].trim_start().to_owned();
            out[at] = format!("{:>7}  {last:>4}  {first}", key.records);
        }

        out.push(String::new());
        out.push("RECORDS, THE NEWEST FIRST".into());
        let mut newest: Vec<(&str, &Entry)> = hosts
            .iter()
            .flat_map(|(_, h)| &h.writers)
            .flat_map(|(agent, w)| w.newest.iter().map(move |e| (agent.as_str(), e)))
            .collect();
        newest.sort_by_key(|(_, e)| Reverse((e.at, e.number)));
        newest.truncate(LISTED);
        self.entries(&mut out, &newest, width);
        match self.view.unicode {
            true => out,
            // The same words in the signs that every terminal has.
            false => out
                .into_iter()
                .map(|l| l.replace(" · ", ", ").replace('…', "..."))
                .map(|l| l.replace(|c: char| !c.is_ascii(), "?"))
                .collect(),
        }
    }

    fn writer_line(&self, who: &str, usage: &Use, name: usize) -> String {
        let state = if usage.active(self.now) {
            "writing"
        } else {
            "idle"
        };
        let last = usage
            .last
            .map_or("-".into(), |t| largest(since(self.now, t)));
        let mut signers: Vec<String> = Vec::new();
        for (print, _) in usage.signers() {
            let who = self.ledger.signer(print);
            let who = match who.name {
                // A name of a keyring needs more words than the column has.
                Some(_) if who.keyring.is_none() => who.say(),
                _ => who.short(),
            };
            if !signers.contains(&who) {
                signers.push(who);
            }
        }
        if usage.refused > 0 {
            signers.push(format!("{} refused", usage.refused));
        }
        let signers = match signers.is_empty() {
            true => "-".into(),
            false => signers.join("; "),
        };
        let who = panes::cut(who, name);
        format!(
            "{who:<name$}  {state:<7}  {:>4.1}  {:>7}  {:>6}  {last:>4}  {signers}",
            usage.rate(self.now),
            usage.records,
            gigabytes(usage.bytes as f64),
        )
    }

    /// Each record: how long ago, what it is, and who signed it behind that,
    /// or on a line of its own where both have no room.
    fn entries(&self, out: &mut Vec<String>, newest: &[(&str, &Entry)], width: usize) {
        let rows: Vec<_> = newest
            .iter()
            .map(|(agent, e)| {
                let ago = e.at.map_or(String::new(), |t| largest(since(self.now, t)));
                let text = format!("{ago:>6}  {}", e.line(Some(&writer_name(agent))));
                let signed = e.signed.as_ref().map(|s| self.ledger.says(s));
                (text, signed.unwrap_or_default())
            })
            .collect();
        let cells = |text: &str| text.chars().count();
        let signed = rows.iter().filter(|(_, signed)| !signed.is_empty());
        let widths: Vec<_> = signed
            .map(|(text, signed)| (cells(text), cells(signed)))
            .collect();
        let at = panes::signed_column(&widths, width);
        for (text, signed) in &rows {
            if signed.is_empty() {
                out.push(panes::cut(text, width));
            } else if cells(text) + 2 <= at && at + cells(signed) <= width {
                out.push(format!("{text:<at$}{signed}"));
            } else {
                out.push(panes::cut(text, width));
                indented(out, signed, RECORD, width);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{board, keys, render};
    use super::*;
    use std::path::Path;

    fn press(s: &mut Snapshot, code: u8) {
        assert!(!s.handle(code, Path::new("tests/fixtures/top")));
    }

    #[test]
    fn the_page_names_who_signed() {
        let mut s = super::super::tests::agents_fixture();
        let (ledger, print) = board::tests::signed("page-signed");
        s.view.unicode = true;
        s.reconcile();
        for size in [(80, 24), (120, 40), (200, 50)] {
            s.size = size;
            let table = render(&s).0;
            press(&mut s, b'd');
            assert!(render(&s).0.contains("Ledger  reading..."));
            s.ledger = ledger.clone();
            let all = render(&s).0;
            for text in [
                "HOST, AGENT  STATE    /MIN  RECORDS    SIZE  LAST  SIGNED BY",
                "  Reef       writing   0.1        1    0 KB   30s  machine · desk\r",
                "RECORDS  LAST  KEYS THAT SIGNED",
                "Ana · administrator ·",
                "machine · desk ·",
                &print,
                "#5 Reef end L1         signed by machine · desk",
                "#7 Kelp end L2         signature refused: the signature does not fit",
            ] {
                assert!(all.contains(text), "{size:?} {text}\n{all}");
            }
            let wide = |l: &&str| l.chars().count() >= usize::from(size.0);
            let long: Vec<_> = s
                .page()
                .iter()
                .map(String::as_str)
                .filter(wide)
                .map(str::to_owned)
                .collect();
            assert!(long.is_empty(), "{long:?}");
            press(&mut s, b'J');
            press(&mut s, keys::ESC);
            assert_eq!(render(&s).0, table);
            press(&mut s, b'd');
            press(&mut s, b'd');
            assert_eq!(render(&s).0, table);
            s.ledger = Default::default();
        }
        // Where both have no room the signer stands under the record.
        s.size = (60, 60);
        s.ledger = ledger.clone();
        let page = s.page();
        let at = page.iter().position(|l| l.ends_with("#7 Kelp end L2"));
        let under = &page[at.expect("the record itself") + 1];
        assert!(under.starts_with("        signature refused: "), "{page:?}");
        // A terminal with few signs has the same words in others.
        s.view.unicode = false;
        s.ledger = ledger;
        let page = s.page().join("\n");
        assert!(
            page.is_ascii() && page.contains("signed by machine, desk"),
            "{page}"
        );
    }
}
