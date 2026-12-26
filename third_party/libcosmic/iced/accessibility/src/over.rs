//! lume: what lies over what.
//!
//! A window lays things on one another: a menu, and under it the list it is
//! of. What is under is not seen, and a click there is not its. Where layers
//! are made each says what it covers, by its place; what has its middle under
//! one of those is not told. That is asked last of all, when it is known how
//! much shows of each thing and where.

use std::collections::{HashMap, HashSet};

use accesskit::{NodeId, Point, Rect};

use crate::described::number;
use crate::{A11yNode, A11yTree};

/// How a thing covers what is under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cover {
    /// It is drawn there, or may be: what is under it may be seen, and may be
    /// clicked. Nobody can tell, so the window is told in part.
    Drawn,
    /// A click there is its own.
    Taken,
}

/// A place that is covered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Over {
    at: Rect,
    how: Cover,
    z: u32,
}

impl Over {
    /// `width` by `height` from `x`, `y`.
    #[must_use]
    pub fn new(x: f32, y: f32, width: f32, height: f32, how: Cover) -> Self {
        let (x, y) = (f64::from(x), f64::from(y));
        let (right, foot) = (x + f64::from(width), y + f64::from(height));
        Self {
            at: Rect::new(x, y, right, foot),
            how,
            z: 0,
        }
    }

    /// Whether a click there is its own.
    #[must_use]
    pub fn is_taken(&self) -> bool {
        self.how == Cover::Taken
    }

    pub(crate) fn scaled(mut self, by: f64) -> Self {
        let at = self.at;
        self.at = Rect::new(at.x0 * by, at.y0 * by, at.x1 * by, at.y1 * by);
        self
    }

    /// What is left of it `within`, scrolled `by`.
    #[must_use]
    pub fn seen_through(mut self, by: (f64, f64), within: Rect) -> Option<Self> {
        let at = self.at;
        self.at = Rect::new(at.x0 - by.0, at.y0 - by.1, at.x1 - by.0, at.y1 - by.1)
            .intersect(within);
        (self.at.width() > 0.0 && self.at.height() > 0.0).then_some(self)
    }
}

impl A11yTree {
    /// How high the highest thing in it lies.
    pub(crate) fn top(&self) -> u32 {
        let nodes = self.root().iter().chain(self.children()).map(|n| n.z);
        nodes.chain(self.overs.iter().map(|o| o.z)).max().unwrap_or(0)
    }

    /// Trees on one another, from the lowest, each with what it covers.
    pub fn layers(layers: impl Iterator<Item = (Self, Vec<Over>)>) -> Self {
        let mut floor = 0;
        Self::join(layers.map(|(mut tree, covers)| {
            for n in tree.root_mut() {
                n.z += floor;
            }
            for n in tree.children_mut() {
                n.z += floor;
            }
            for o in &mut tree.overs {
                o.z += floor;
            }
            // The lowest is over nothing here.
            if floor > 0 {
                tree.overs
                    .extend(covers.into_iter().map(|o| Over { z: floor, ..o }));
            }
            floor = tree.top().max(floor) + 1;
            tree
        }))
    }

    /// Without what has the middle of what shows of it covered. What is in one
    /// that is, and is not itself, is then in what that one was in.
    #[must_use]
    pub(crate) fn uncovered(self) -> Self {
        eprintln!("CALADO já em parte antes do coberto: {}", self.is_partial());
        if self.overs.is_empty() {
            return self;
        }
        let mut is_partial = self.is_partial();
        let mut gone = HashSet::new();
        for n in self.root().iter().chain(self.children()) {
            let Some(b) = n.node().bounds() else { continue };
            let middle = Point::new((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
            let mut over = self
                .overs
                .iter()
                .filter(|o| o.z > n.z && o.at.contains(middle))
                .peekable();
            if over.peek().is_some() {
                let under: Vec<_> = over.clone().copied().collect();
                if !over.any(Over::is_taken) {
                    is_partial = true;
                    eprintln!("CALADO por baixo do pintado: {:?} em {under:?}", n.node());
                }
                let _ = gone.insert(number(n.id()));
            }
        }
        if gone.is_empty() {
            return self;
        }
        let of: HashMap<NodeId, Vec<NodeId>> = self
            .root()
            .iter()
            .chain(self.children())
            .map(|n| (number(n.id()), n.node().children().to_vec()))
            .collect();
        // In their order, those that are gone giving their place to what they held.
        let left = |ids: &[NodeId]| {
            let (mut left, mut met) = (Vec::new(), HashSet::new());
            let mut next: Vec<NodeId> = ids.iter().rev().copied().collect();
            while let Some(id) = next.pop() {
                if !gone.contains(&id) {
                    left.push(id);
                } else if met.insert(id) {
                    next.extend(of.get(&id).into_iter().flatten().rev());
                }
            }
            left
        };
        let tops: Vec<NodeId> =
            self.root().iter().map(|n| number(n.id())).collect();
        let tops: HashSet<NodeId> = left(&tops).into_iter().collect();
        let (root, children): (Vec<A11yNode>, Vec<A11yNode>) = self
            .root()
            .iter()
            .chain(self.children())
            .filter(|n| !gone.contains(&number(n.id())))
            .cloned()
            .map(|mut n| {
                if n.node().children().iter().any(|c| gone.contains(c)) {
                    let of_it = left(n.node().children());
                    n.node_mut().set_children(of_it);
                }
                n
            })
            .partition(|n| tops.contains(&number(n.id())));
        Self::new(root, children).in_part(is_partial)
    }
}
