//! lume: menus that are windows of their own, told in the window they are of.
//!
//! Whoever reads a window reads one tree, and a menu may go past its edges:
//! what is in one is told where the compositor put it, counted from the
//! window's own corner. While one is open the click is its, wherever it falls:
//! nothing else of the window is told.

use accesskit::{Action, HasPopup, Node, NodeId, Rect, Role};
use std::collections::{HashMap, HashSet};

use crate::described::number;
use crate::{A11yId, A11yNode, A11yTree, Over};

/// One that is open, all of it in the same points as the others.
#[derive(Debug, Clone)]
pub struct Menu {
    /// The place in the list of the one it was opened from, which comes before
    /// it. `None` is the window.
    pub of: Option<usize>,
    /// Its top left corner, from the one of what it was opened from.
    pub at: (f64, f64),
    pub size: (f64, f64),
    /// Where what it was opened from has what opened it.
    pub opener: (f64, f64),
    /// What is in it, from its own corner, and what that covers.
    pub tree: A11yTree,
    pub covers: Vec<Over>,
}

/// Where no widget's number gets to.
const NUMBERS: u64 = 1 << 63;

impl A11yTree {
    /// The same, each point of it being `by`.
    #[must_use]
    pub fn scaled(mut self, by: f64) -> Self {
        for n in self.root_mut() {
            scale(n, by);
        }
        for n in self.children_mut() {
            scale(n, by);
        }
        self.overs = scaled_overs(self.overs, by);
        self
    }

    /// With places covered by what is no part of it: a tip in a window of its
    /// own.
    #[must_use]
    pub fn under(self, covers: Vec<Over>) -> Self {
        let over = (Self::default(), covers);
        Self::layers([(self, Vec::new()), over].into_iter())
    }

    /// Whether anything in it can be used.
    #[must_use]
    pub fn has_use(&self) -> bool {
        self.root()
            .iter()
            .chain(self.children())
            .any(|n| is_used(n.node()))
    }
}

fn is_used(node: &Node) -> bool {
    node.supports_action(Action::Click) || node.supports_action(Action::Focus)
}

fn scale(n: &mut A11yNode, by: f64) {
    if let Some(b) = n.node().bounds() {
        n.node_mut().set_bounds(times(b, by));
    }
}

fn times(b: Rect, by: f64) -> Rect {
    Rect::new(b.x0 * by, b.y0 * by, b.x1 * by, b.y1 * by)
}

/// The same places, each point being `by`.
#[must_use]
pub fn scaled_overs(overs: Vec<Over>, by: f64) -> Vec<Over> {
    overs.into_iter().map(|o| o.scaled(by)).collect()
}

/// All there is to tell while `menus` are open, each after the one it was
/// opened from: them, with what is in them, and each in what opened it.
#[must_use]
pub fn menus(menus: Vec<Menu>) -> A11yTree {
    // Where each is, and how it hangs from the others.
    let mut at: Vec<Rect> = Vec::with_capacity(menus.len());
    let mut hung = Vec::with_capacity(menus.len());
    let mut layers = Vec::with_capacity(menus.len());
    for (n, menu) in menus.into_iter().enumerate() {
        let of = menu.of.filter(|of| *of < n);
        let from = of.map_or((0.0, 0.0), |of| (at[of].x0, at[of].y0));
        let (x, y) = (from.0 + menu.at.0, from.1 + menu.at.1);
        let place = Rect::new(x, y, x + menu.size.0, y + menu.size.1);
        let opener = accesskit::Point::new(
            from.0 + menu.opener.0,
            from.1 + menu.opener.1,
        );
        hung.push(of.map(|of| (of, opener)));

        // It is cut to its own window, and not to the one it is of.
        let is_named = all_named(&menu.tree);
        let tree = menu.tree.seen_through((-x, -y), place).in_part(!is_named);
        let covers = menu
            .covers
            .into_iter()
            .filter_map(|o| o.seen_through((-x, -y), place))
            .collect();
        let mut node = Node::new(Role::Menu);
        node.set_bounds(place);
        let node = A11yNode::new(node, A11yId::from(NUMBERS + n as u64));
        layers.push((A11yTree::node_with_child_tree(node, tree), covers));
        at.push(place);
    }

    let mut all = A11yTree::layers(layers.into_iter());
    // A menu with another over the middle of it is still what its items are in.
    for n in all.root_mut() {
        n.z = u32::MAX;
    }
    let tree = all.uncovered();
    let is_partial = tree.is_partial();
    let mut nodes: Vec<A11yNode> =
        tree.root().iter().chain(tree.children()).cloned().collect();
    let place_of = |nodes: &[A11yNode], id: u64| {
        nodes.iter().position(|n| number(n.id()) == NodeId(id))
    };
    // From the last: what opened one is looked for among what is of a menu, not
    // among what already hangs from it.
    let mut inside = HashSet::new();
    for (n, hung) in hung.iter().enumerate().rev() {
        let Some((of, opener)) = hung else { continue };
        let of = NUMBERS + *of as u64;
        let own = NUMBERS + n as u64;
        let found = held_by(&nodes, NodeId(of))
            .into_iter()
            .filter(|i| nodes[*i].node().supports_action(Action::Click))
            .filter_map(|i| Some((i, nodes[i].node().bounds()?)))
            .filter(|(_, b)| b.contains(*opener))
            .min_by(|(_, a), (_, b)| a.area().total_cmp(&b.area()));
        let holder = match found {
            Some((i, _)) => {
                let node = nodes[i].node_mut();
                node.set_has_popup(HasPopup::Menu);
                node.set_expanded(true);
                Some(i)
            }
            None => place_of(&nodes, of),
        };
        if let Some(i) = holder {
            nodes[i].node_mut().push_child(NodeId(own));
            let _ = inside.insert(NodeId(own));
        }
    }
    let (root, children) = nodes.into_iter().partition(|n| {
        let id = number(n.id());
        id.0 >= NUMBERS && !inside.contains(&id)
    });
    A11yTree::new(root, children).in_part(is_partial).cut()
}

/// The places in `nodes` of all there is in `top`.
fn held_by(nodes: &[A11yNode], top: NodeId) -> Vec<usize> {
    let at: HashMap<NodeId, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (number(n.id()), i))
        .collect();
    let (mut all, mut met) = (Vec::new(), HashSet::from([top]));
    let mut next = vec![top];
    while let Some(id) = next.pop() {
        for child in at
            .get(&id)
            .into_iter()
            .flat_map(|i| nodes[*i].node().children())
        {
            if met.insert(*child) {
                all.extend(at.get(child));
                next.push(*child);
            }
        }
    }
    all
}

/// Whether each thing that can be clicked says what it is, by itself or by
/// what is in it.
fn all_named(tree: &A11yTree) -> bool {
    let nodes: Vec<A11yNode> =
        tree.root().iter().chain(tree.children()).cloned().collect();
    let says = |n: &A11yNode| {
        let is =
            |words: Option<&str>| words.is_some_and(|w| !w.trim().is_empty());
        is(n.node().label())
            || is(n.node().value())
            || !n.node().labelled_by().is_empty()
    };
    nodes
        .iter()
        .filter(|n| n.node().supports_action(Action::Click))
        .all(|n| {
            says(n)
                || held_by(&nodes, number(n.id()))
                    .into_iter()
                    .any(|i| says(&nodes[i]))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{COMPLETE, Cover, Id, described};

    const ROOT: NodeId = NodeId(9_000_000_000);

    /// Rows of 20 points, one under the other, each a button with this number.
    fn menu(at: (f64, f64), rows: &[u64]) -> Menu {
        let rows = rows.iter().enumerate().map(|(i, id)| {
            let mut n = Node::new(Role::Button);
            n.set_bounds(Rect::new(
                0.0,
                i as f64 * 20.0,
                100.0,
                i as f64 * 20.0 + 20.0,
            ));
            n.set_label(format!("item {id}"));
            n.add_action(Action::Click);
            A11yTree::leaf(n, Id::from(*id))
        });
        let tree = A11yTree::join(rows);
        let size = (100.0, tree.root().len() as f64 * 20.0);
        let covers =
            vec![Over::new(0.0, 0.0, 100.0, size.1 as f32, Cover::Taken)];
        Menu {
            of: None,
            at,
            size,
            opener: (5.0, 5.0),
            tree,
            covers,
        }
    }

    fn told(all: Vec<Menu>) -> Vec<(u64, Node)> {
        described(ROOT, "w", (50.0, 50.0), menus(all), None)
            .expect("a tree")
            .nodes
            .into_iter()
            .map(|(id, n)| (id.0, n))
            .collect()
    }

    fn of(told: &[(u64, Node)], id: u64) -> &Node {
        &told.iter().find(|(i, _)| *i == id).expect("told").1
    }

    #[test]
    fn what_is_in_one_is_told_where_it_is_past_the_edges_of_the_window() {
        let told = told(vec![menu((40.0, 45.0), &[2, 3])]);
        assert_eq!(told.len(), 4);
        assert_eq!(told[0].1.bounds(), Some(Rect::new(0.0, 0.0, 50.0, 50.0)));
        assert_eq!(told[0].1.author_id(), Some(COMPLETE));
        let of_it = of(&told, NUMBERS);
        assert_eq!(of_it.role(), Role::Menu);
        assert_eq!(of_it.bounds(), Some(Rect::new(40.0, 45.0, 140.0, 85.0)));
        assert_eq!(of_it.children(), [NodeId(2), NodeId(3)]);
        assert_eq!(
            of(&told, 3).bounds(),
            Some(Rect::new(40.0, 65.0, 140.0, 85.0))
        );
        // Turned over by the edge of the monitor, it is before the window.
        let told = self::told(vec![menu((-70.0, -30.0), &[2])]);
        assert_eq!(
            of(&told, 2).bounds(),
            Some(Rect::new(-70.0, -30.0, 30.0, -10.0))
        );
    }

    #[test]
    fn one_opened_from_an_item_is_in_that_item() {
        let mut sub = menu((95.0, 20.0), &[7, 8]);
        (sub.of, sub.opener) = (Some(0), (50.0, 30.0));
        let mut third = menu((95.0, 0.0), &[9]);
        (third.of, third.opener) = (Some(1), (50.0, 10.0));
        let told =
            told(vec![menu((10.0, 10.0), &[2, 3, 4]), sub.clone(), third]);
        assert_eq!(told[0].1.children(), [NodeId(NUMBERS)]);
        assert_eq!(of(&told, 3).children(), [NodeId(NUMBERS + 1)]);
        assert_eq!(of(&told, 3).is_expanded(), Some(true));
        assert_eq!(of(&told, 7).children(), [NodeId(NUMBERS + 2)]);
        assert_eq!(
            of(&told, 7).bounds(),
            Some(Rect::new(105.0, 30.0, 205.0, 50.0))
        );
        assert_eq!(
            of(&told, 9).bounds(),
            Some(Rect::new(200.0, 30.0, 300.0, 50.0))
        );
        // Opened from no item that is known: of the menu all the same.
        sub.opener = (50.0, 500.0);
        let told = self::told(vec![menu((10.0, 10.0), &[2, 3]), sub]);
        assert!(of(&told, NUMBERS).children().contains(&NodeId(NUMBERS + 1)));
    }

    /// It opened to the left, over half of the one it is of.
    #[test]
    fn an_item_under_another_menu_is_not_told_and_the_rest_are() {
        let mut sub = menu((-10.0, 20.0), &[7]);
        (sub.of, sub.opener) = (Some(0), (50.0, 5.0));
        let told = told(vec![menu((10.0, 10.0), &[2, 3, 4]), sub]);
        assert!(told.iter().all(|(id, _)| *id != 3));
        let upper = of(&told, NUMBERS);
        assert_eq!(upper.children(), [NodeId(2), NodeId(4)]);
        assert_eq!(of(&told, 2).children(), [NodeId(NUMBERS + 1)]);
        assert_eq!(told[0].1.author_id(), Some(COMPLETE));
    }

    #[test]
    fn one_with_an_item_that_says_nothing_is_not_told_in_full() {
        let is_complete = |menu| told(vec![menu])[0].1.author_id().is_some();
        assert!(is_complete(menu((0.0, 0.0), &[2, 3])));
        let mut mute = menu((0.0, 0.0), &[2, 3]);
        mute.tree.root_mut()[1].node_mut().clear_label();
        assert!(!is_complete(mute.clone()));
        // The words in it are its name.
        let mut words = Node::new(Role::Label);
        words.set_bounds(Rect::new(0.0, 20.0, 50.0, 30.0));
        words.set_value("Delete");
        mute.tree
            .children_mut()
            .push(A11yNode::new(words, Id::from(5u64)));
        mute.tree.root_mut()[1].node_mut().push_child(NodeId(5));
        assert!(is_complete(mute));
        let mut silent = menu((0.0, 0.0), &[2]);
        silent.tree = silent.tree.in_part(true);
        assert!(!is_complete(silent));
    }

    /// It goes by the hand, and what is beside it is still told.
    #[test]
    fn a_tip_only_covers_what_is_under_it() {
        let tip = vec![Over::new(0.0, 25.0, 100.0, 10.0, Cover::Taken)];
        let below = menu((0.0, 0.0), &[2, 3]).tree.under(tip);
        let told = described(ROOT, "w", (100.0, 100.0), below, None).unwrap();
        let ids: Vec<u64> = told.nodes.iter().map(|(id, _)| id.0).collect();
        assert_eq!(ids, [ROOT.0, 2]);
    }

    #[test]
    fn larger_points_move_it_all() {
        let tip = vec![Over::new(0.0, 0.0, 10.0, 10.0, Cover::Taken)];
        let tree = menu((0.0, 0.0), &[2]).tree.under(tip).scaled(1.5);
        assert_eq!(
            tree.root()[0].node().bounds(),
            Some(Rect::new(0.0, 0.0, 150.0, 30.0))
        );
        let larger = vec![Over::new(0.0, 0.0, 15.0, 15.0, Cover::Taken)];
        let expected = menu((0.0, 0.0), &[2]).tree.under(larger);
        assert_eq!(tree.overs, expected.overs);
    }
}
