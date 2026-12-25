// SPDX-License-Identifier: BSD-3-Clause
//! Where each panel stands. The panels always fill the screen: one that is
//! hidden leaves its room to the others. A border moves by the user's hand
//! alone: nothing here knows how much a panel has to say.
use super::canvas::Rect;
use std::collections::BTreeMap;

/// The smallest screen the panels are drawn on.
pub const LEAST: (usize, usize) = (80, 22);
/// From here on the panels stand in two columns of the same width.
const WIDE: usize = 116;

/// The computer's rows with its four graphs beside each other, and from where
/// on they stand two by two.
const BESIDE: usize = 7;
const SQUARE: usize = 11;

pub type Places = [Option<Rect>; 5];

/// A border between two panels that the mouse can move. The names are those
/// that `view.json` has; on a narrow screen the panels stand otherwise, and
/// their borders are others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edge {
    Columns,
    Computer,
    Providers,
    Inspector,
    Events,
    NarrowComputer,
    NarrowLists,
    NarrowProviders,
    NarrowEvents,
}

impl Edge {
    pub const ALL: [(Self, &'static str); 9] = [
        (Self::Columns, "columns"),
        (Self::Computer, "computer"),
        (Self::Providers, "providers"),
        (Self::Inspector, "inspector"),
        (Self::Events, "events"),
        (Self::NarrowComputer, "narrow_computer"),
        (Self::NarrowLists, "narrow_lists"),
        (Self::NarrowProviders, "narrow_providers"),
        (Self::NarrowEvents, "narrow_events"),
    ];
}

/// Where the user moved the borders to, in thousandths of the room that the
/// two sides share, so that they fit a window of another size, too.
pub type Sizes = BTreeMap<Edge, u16>;

/// A border as it stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divider {
    pub edge: Edge,
    /// Both lines of the frames that meet there.
    pub at: Rect,
    /// It moves to the sides, not up and down.
    pub sideways: bool,
    /// The first cell of its second side.
    pub now: usize,
    from: usize,
    len: usize,
    least: [usize; 2],
}

impl Divider {
    /// What to keep for a border that is moved to this cell.
    pub fn moved(&self, to: usize) -> u16 {
        let first = to.saturating_sub(self.from);
        let first = first.clamp(self.least[0], self.len - self.least[1]);
        ((first * 1000 + self.len / 2) / self.len) as u16
    }
}

/// Cuts places in two, where the user or else Aeon wants it.
struct Cutter<'a> {
    sizes: &'a Sizes,
    made: Vec<Divider>,
}

impl Cutter<'_> {
    /// `own` is the first side's length where the user chose none; no side
    /// gets shorter than `least` by the user's choice.
    fn cut(
        &mut self,
        (edge, sideways): (Edge, bool),
        r: Rect,
        shown: [bool; 2],
        own: usize,
        least: [usize; 2],
    ) -> [Option<Rect>; 2] {
        if shown != [true; 2] {
            return shown.map(|on| on.then_some(r));
        }
        let (from, len) = if sideways { (r.x, r.w) } else { (r.y, r.h) };
        let roomy = len >= least[0] + least[1];
        let first = match self.sizes.get(&edge) {
            Some(&share) if roomy => {
                ((usize::from(share) * len + 500) / 1000).clamp(least[0], len - least[1])
            }
            _ => own.min(len),
        };
        let now = from + first;
        let (a, b, at) = match sideways {
            true => (
                Rect::new(r.x, r.y, first, r.h),
                Rect::new(now, r.y, len - first, r.h),
                Rect::new(now.saturating_sub(1), r.y, 2, r.h),
            ),
            false => (
                Rect::new(r.x, r.y, r.w, first),
                Rect::new(r.x, now, r.w, len - first),
                Rect::new(r.x, now.saturating_sub(1), r.w, 2),
            ),
        };
        if roomy {
            self.made.push(Divider {
                edge,
                at,
                sideways,
                now,
                from,
                len,
                least,
            });
        }
        [Some(a), Some(b)]
    }
}

/// The fewest rows of a list and of the graphs, and the fewest rows and
/// cells of the inspector.
const LIST: usize = 5;
/// The providers' rows: the five that Aeon always shows, in their frame.
const PROVIDERS: usize = 7;
const GRAPHS: usize = BESIDE;
const INSPECTOR: usize = 13;
const HALF: usize = 50;

/// From here on the ledger has a place under the events, too, without a
/// panel that leaves for it.
const ROOMY: usize = 40;

pub fn roomy((w, h): (u16, u16)) -> bool {
    usize::from(w) >= WIDE || usize::from(h) >= ROOMY + 2
}

/// The places of computer, providers, agents, events and ledger in `r`, and
/// the borders between them.
pub fn places(r: Rect, shown: [bool; 5], inspects: bool, sizes: &Sizes) -> (Places, Vec<Divider>) {
    let made = Vec::new();
    let mut cutter = Cutter { sizes, made };
    let places = arranged(r, shown, inspects, &mut cutter);
    (places, cutter.made)
}

fn arranged(r: Rect, shown: [bool; 5], inspects: bool, c: &mut Cutter) -> Places {
    let [mut computer, mut providers, agents, events, ledger] = shown;
    if r.w >= WIDE {
        providers |= inspects;
        let left = [computer, agents];
        let right = [providers, events || ledger];
        let sides = [left != [false; 2], right != [false; 2]];
        let [a, b] = c.cut((Edge::Columns, true), r, sides, r.w - r.w / 2, [HALF; 2]);
        let own = charts(r.h);
        let [computer, agents] = a.map_or([None; 2], |a| {
            c.cut((Edge::Computer, false), a, left, own, [GRAPHS, LIST])
        });
        // The events get what the providers leave; the inspector takes three
        // rows of five.
        let (edge, own, top) = match inspects {
            true => (Edge::Inspector, 3 * r.h / 5, INSPECTOR),
            false => (Edge::Providers, PROVIDERS.min(r.h / 2), LIST),
        };
        let foot = if events && ledger { 2 * LIST } else { LIST };
        let [providers, low] = b.map_or([None; 2], |b| {
            c.cut((edge, false), b, right, own, [top, foot])
        });
        let [events, ledger] = halves(c, Edge::Events, low, [events, ledger]);
        return [computer, providers, agents, events, ledger];
    }
    // Under each other, the last two side by side.
    let past = events || ledger;
    let last = providers || past;
    // The graphs two by two where the table keeps the larger part, and three
    // rows of ten for what is under it.
    let mut top = if r.h >= ROOMY { SQUARE } else { BESIDE };
    let mut foot = PROVIDERS.max(3 * r.h / 10);
    if events && ledger {
        foot = foot.max(11);
        // On a low screen the graphs leave their place to the ledger.
        computer &= r.h >= ROOMY || !agents;
    }
    if computer && !agents && last {
        top = r.h / 2;
    }
    let above = computer || agents;
    let least = [
        match (computer, agents) {
            (true, true) => GRAPHS + LIST,
            (true, false) => GRAPHS,
            _ => LIST,
        },
        if events && ledger { 2 * LIST } else { LIST },
    ];
    let own = if agents {
        r.h.saturating_sub(foot)
    } else {
        top
    };
    let [rest, low] = c.cut((Edge::NarrowLists, false), r, [above, last], own, least);
    let [computer, agents] = rest.map_or([None; 2], |rest| {
        // The user may have left it less room than Aeon would.
        let own = top.min(rest.h.saturating_sub(LIST));
        let both = [computer, agents];
        c.cut(
            (Edge::NarrowComputer, false),
            rest,
            both,
            own,
            [GRAPHS, LIST],
        )
    });
    // Its row has more to say than an event's.
    let (right, least) = match ledger {
        true => (r.w.saturating_sub(38).min(60), 38),
        false => (r.w.saturating_sub(48).min(47), 30),
    };
    let [providers, low] = low.map_or([None; 2], |low| {
        let own = r.w - right;
        c.cut(
            (Edge::NarrowProviders, true),
            low,
            [providers, past],
            own,
            [40, least],
        )
    });
    let [events, ledger] = halves(c, Edge::NarrowEvents, low, [events, ledger]);
    [computer, providers, agents, events, ledger]
}

/// The events and the ledger under them, which gets the smaller half.
fn halves(c: &mut Cutter, edge: Edge, r: Option<Rect>, shown: [bool; 2]) -> [Option<Rect>; 2] {
    r.map_or([None; 2], |r| {
        c.cut((edge, false), r, shown, r.h.div_ceil(2), [LIST; 2])
    })
}

/// The computer's rows on the left of a window of `h`: three of eight, or its
/// graphs beside each other where they would be too low two by two.
fn charts(h: usize) -> usize {
    match 3 * h / 8 {
        low if low < SQUARE => BESIDE,
        high => high,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every way to show and hide the panels.
    fn every() -> impl Iterator<Item = [bool; 5]> {
        (0..32).map(|n: usize| [0, 1, 2, 3, 4].map(|i| n >> i & 1 == 1))
    }

    #[test]
    fn the_shown_panels_fill_the_screen_and_never_overlap() {
        for (w, h) in [
            (80, 20),
            (80, 22),
            (100, 28),
            (115, 60),
            (116, 20),
            (118, 38),
            (200, 58),
        ] {
            for shown in every() {
                let r = Rect::new(0, 1, w, h);
                let places = super::places(r, shown, false, &Sizes::new()).0;
                let mut taken = vec![0; w * h];
                for (i, (place, shown)) in places.iter().zip(shown).enumerate() {
                    // Only the computer's leaves, for the ledger.
                    let left = i == 0 && w < WIDE && h < ROOMY && places[4].is_some();
                    assert!(place.is_some() == shown || left, "{w}x{h} {i}");
                    let Some(p) = place else { continue };
                    assert!(p.w >= 30 && p.h >= 5, "{w}x{h} {places:?}");
                    for y in p.y..p.y + p.h {
                        for x in p.x..p.right() {
                            taken[(y - 1) * w + x] += 1;
                        }
                    }
                }
                let want = i32::from(shown != [false; 5]);
                assert!(
                    taken.iter().all(|&n| n == want),
                    "{w}x{h} {shown:?} {places:?}"
                );
            }
        }
    }

    #[test]
    fn an_open_inspector_gets_room_above_the_events() {
        for shown in [
            [true, true, true, true, false],
            [true, false, true, true, false],
        ] {
            let places = super::places(Rect::new(0, 1, 120, 38), shown, true, &Sizes::new()).0;
            let [_, inspector, _, events] = [0, 1, 2, 3].map(|i| places[i]).map(Option::unwrap);
            assert!(inspector.h >= 20 && events.h >= 14, "{places:?}");
            assert_eq!((inspector.x, events.x), (60, 60));
        }
    }

    #[test]
    fn each_panel_has_a_useful_size_of_its_own() {
        for (w, h) in [(120, 38), (200, 58), (80, 56)] {
            let [computer, providers, agents, events, ledger] =
                super::places(Rect::new(0, 1, w, h), [true; 5], false, &Sizes::new())
                    .0
                    .map(Option::unwrap);
            assert!(agents.h > computer.h && agents.h >= h / 3, "{w}x{h}");
            assert!(computer.h >= SQUARE, "{w}x{h} {computer:?}");
            assert!(providers.h >= PROVIDERS && events.h >= ledger.h, "{w}x{h}");
            if w >= WIDE {
                assert_eq!((providers.h, computer.w), (PROVIDERS, providers.w));
            }
        }
    }

    #[test]
    fn a_moved_border_stands_where_it_was_let_go_and_leaves_room_for_both() {
        for (w, h) in [(80, 20), (100, 56), (116, 20), (200, 58)] {
            for shown in every() {
                for inspects in [false, true] {
                    let r = Rect::new(0, 1, w, h);
                    let (_, edges) = super::places(r, shown, inspects, &Sizes::new());
                    for d in edges {
                        for to in (0..=w.max(h) + 1).step_by(3) {
                            let sizes = Sizes::from([(d.edge, d.moved(to))]);
                            let (places, now) = super::places(r, shown, inspects, &sizes);
                            let now = now.iter().find(|n| n.edge == d.edge).unwrap();
                            let want = (d.from + d.least[0])..=(d.from + d.len - d.least[1]);
                            assert!(want.contains(&now.now), "{d:?} {to}");
                            if want.contains(&to) {
                                assert_eq!(now.now, to, "{d:?}");
                            }
                            let all = places.iter().flatten();
                            assert_eq!(all.clone().map(|p| p.w * p.h).sum::<usize>(), w * h);
                            assert!(all.clone().all(|p| p.w >= 30 && p.h >= 4), "{places:?}");
                        }
                    }
                }
            }
        }
    }
}
