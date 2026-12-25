// SPDX-License-Identifier: BSD-3-Clause
//! The order of the tasks under a provider. In each one those without a task
//! number are a block of their own above those that have one.
use super::{ended, keys::Sort, runs::Run};
use std::cmp::{Ordering, Reverse};

/// A session with its background agents, which stay under it.
pub(super) type Family<'a> = Vec<&'a Run>;
/// The families of one model, or of none that is known.
pub(super) type Model<'a> = (Option<&'a String>, Vec<Family<'a>>);

/// The number of a job's task, when it has one.
fn number(job: &Run) -> Option<&str> {
    job.task.as_deref().and_then(ended::number)
}

pub(super) fn numbered(job: &Run) -> bool {
    number(job).is_some()
}

/// `T9` before `T10`: the letters, the first figure as a number, the rest.
fn by_number(id: &str) -> (String, u128, String) {
    let digits = id.find(|c: char| c.is_ascii_digit()).unwrap_or(id.len());
    let (letters, rest) = id.split_at(digits);
    let end = rest.find(|c: char| !c.is_ascii_digit());
    let (figure, rest) = rest.split_at(end.unwrap_or(rest.len()));
    // At most 16 characters, so it always fits.
    let figure = figure.parse().unwrap_or(u128::MAX);
    (letters.to_ascii_uppercase(), figure, rest.to_owned())
}

/// Two values the way round that is asked for, one that is missing last in both.
fn known<T: Ord>(a: Option<T>, b: Option<T>, reversed: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if reversed => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

fn compare(a: &Run, b: &Run, sort: Sort, reversed: bool) -> Ordering {
    let text = |text: Option<String>| text.map(|t| t.to_lowercase());
    match sort {
        Sort::Task => known(number(a).map(by_number), number(b).map(by_number), reversed),
        // `place` has these.
        Sort::Cpu | Sort::Memory | Sort::Time => Ordering::Equal,
        Sort::Worked => known(a.worked.map(Reverse), b.worked.map(Reverse), reversed),
        Sort::Tokens => {
            let used = |job: &Run| job.tokens.map(|(read, wrote)| Reverse(read + wrote));
            known(used(a), used(b), reversed)
        }
        Sort::State => known(
            text(Some(a.state.clone())),
            text(Some(b.state.clone())),
            reversed,
        ),
        Sort::Title => known(text(a.name()), text(b.name()), reversed),
    }
}

/// The models of a provider with their jobs in order: first what has no task
/// number, then what has one. A model with both stands in both blocks.
/// `place` is where the processes of a job stand, for the orders that go by
/// them and for what is alike.
pub(super) fn blocks<'a>(
    own: &[Model<'a>],
    sort: Sort,
    reversed: bool,
    place: impl Fn(&Run) -> usize,
) -> [Vec<Model<'a>>; 2] {
    [false, true].map(|numbered| {
        let mut block = Vec::new();
        for (model, families) in own {
            let mine = families.iter().filter(|f| self::numbered(f[0]) == numbered);
            let mut mine: Vec<_> = mine.cloned().collect();
            mine.sort_by(|a, b| {
                let order = compare(a[0], b[0], sort, reversed);
                order.then_with(|| place(a[0]).cmp(&place(b[0])))
            });
            if !mine.is_empty() {
                block.push((*model, mine));
            }
        }
        block
    })
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
