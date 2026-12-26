//! lume: what a window says of itself, made fit to be handed on.
//!
//! The consumer of accesskit panics at a tree that is not one, and whoever
//! reads it clicks where it says: what is wrong is not told at all.

use std::collections::{HashMap, HashSet};

use accesskit::{Node, NodeId, Rect, Role, Tree, TreeId, TreeUpdate};

use crate::{A11yId, A11yNode, A11yTree, Id};

/// What would have made the reader of a tree panic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrong {
    /// Two nodes with one id.
    Twice(NodeId),
    /// A child that is no node.
    Lost(NodeId),
    /// A child of two nodes.
    HeldByTwo(NodeId),
    /// A node that is nobody's child.
    Orphan(NodeId),
}

impl A11yTree {
    /// What is seen of it `within`, scrolled `by`: each node where it is on
    /// the screen, cut to what shows of it, and none that does not show, nor
    /// what is in one that does not.
    #[must_use]
    pub fn seen_through(self, by: (f64, f64), within: Rect) -> Self {
        let seen = |mut n: A11yNode| {
            if let Some(b) = n.node().bounds() {
                let b = Rect::new(
                    b.x0 - by.0,
                    b.y0 - by.1,
                    b.x1 - by.0,
                    b.y1 - by.1,
                )
                .intersect(within);
                if b.width() <= 0.0 || b.height() <= 0.0 {
                    return None;
                }
                n.node_mut().set_bounds(b);
            }
            Some((number(n.id()), n))
        };
        let is_partial = self.is_partial();
        let overs = self.overs.iter().filter_map(|o| o.seen_through(by, within));
        let overs = overs.collect();
        let root: Vec<_> =
            self.root().iter().cloned().filter_map(seen).collect();
        let mut children: Vec<_> =
            self.children().iter().cloned().filter_map(seen).collect();

        let of: HashMap<NodeId, Vec<NodeId>> = root
            .iter()
            .chain(&children)
            .map(|(id, n)| (*id, n.node().children().to_vec()))
            .collect();
        let mut kept = HashSet::new();
        let mut next: Vec<NodeId> = root.iter().map(|(id, _)| *id).collect();
        while let Some(id) = next.pop() {
            if let Some(children) = of.get(&id) {
                if kept.insert(id) {
                    next.extend(children);
                }
            }
        }
        children.retain(|(id, _)| kept.contains(id));
        let without_the_gone = |(_, mut n): (NodeId, A11yNode)| {
            if n.node().children().iter().any(|c| !kept.contains(c)) {
                let left: Vec<NodeId> = n
                    .node()
                    .children()
                    .iter()
                    .copied()
                    .filter(|c| kept.contains(c))
                    .collect();
                n.node_mut().set_children(left);
            }
            n
        };
        let mut seen = Self::new(
            root.into_iter().map(without_the_gone).collect(),
            children.into_iter().map(without_the_gone).collect(),
        )
        .in_part(is_partial);
        seen.overs = overs;
        seen
    }
}

pub(crate) fn number(id: &A11yId) -> NodeId {
    id.clone().into()
}

/// What the window's `author_id` begins with when every widget on it said what
/// it is. The number of the reading comes after it: read before and after the
/// rest, and the same both times, the rest is of one moment.
pub const COMPLETE: &str = "org.lumeos.complete";

/// The window `root` called `title`, with nothing said of what is in it.
#[must_use]
pub fn bare(root: NodeId, title: &str, size: (f64, f64)) -> TreeUpdate {
    of_window(root, title, size, Vec::new(), Vec::new(), root)
}

/// The window `root` called `title`, `size` big, with what is seen of `tree`
/// in it. `focus` is the widget that has the keyboard, if one has.
///
/// # Errors
/// If it is no tree.
pub fn described(
    root: NodeId,
    title: &str,
    size: (f64, f64),
    tree: A11yTree,
    focus: Option<&Id>,
) -> Result<TreeUpdate, Wrong> {
    let tree = if tree.is_cut {
        tree
    } else {
        tree.seen_through((0.0, 0.0), Rect::new(0.0, 0.0, size.0, size.1))
            .uncovered()
    };
    let is_complete = !tree.is_partial();
    let tops: Vec<NodeId> = tree.root().iter().map(|n| number(n.id())).collect();
    let nodes: Vec<(NodeId, Node)> = tree.into();

    let mut ids = HashSet::from([root]);
    if let Some((id, _)) = nodes.iter().find(|(id, _)| !ids.insert(*id)) {
        return Err(Wrong::Twice(*id));
    }
    let mut held = HashSet::new();
    for child in tops.iter().chain(nodes.iter().flat_map(|(_, n)| n.children())) {
        if *child == root || !ids.contains(child) {
            return Err(Wrong::Lost(*child));
        }
        if !held.insert(*child) {
            return Err(Wrong::HeldByTwo(*child));
        }
    }
    // Held by one each, those out of reach are in a ring.
    let of: HashMap<NodeId, &[NodeId]> =
        nodes.iter().map(|(id, n)| (*id, n.children())).collect();
    let (mut reached, mut next) = (HashSet::new(), tops.clone());
    while let Some(id) = next.pop() {
        reached.insert(id);
        next.extend(of[&id]);
    }
    if let Some((id, _)) = nodes.iter().find(|(id, _)| !reached.contains(id)) {
        return Err(Wrong::Orphan(*id));
    }

    let focus = focus
        .map(|id| number(&A11yId::from(id.clone())))
        .filter(|id| reached.contains(id))
        .unwrap_or(root);
    let mut update = of_window(root, title, size, tops, nodes, focus);
    if is_complete {
        update.nodes[0].1.set_author_id(COMPLETE);
    }
    Ok(update)
}

fn of_window(
    root: NodeId,
    title: &str,
    size: (f64, f64),
    tops: Vec<NodeId>,
    mut nodes: Vec<(NodeId, Node)>,
    focus: NodeId,
) -> TreeUpdate {
    let mut window = Node::new(Role::Window);
    if !title.is_empty() {
        window.set_label(title);
    }
    window.set_bounds(Rect::new(0.0, 0.0, size.0, size.1));
    window.set_children(tops);
    nodes.insert(0, (root, window));
    TreeUpdate {
        tree_id: TreeId::ROOT,
        nodes,
        tree: Some(Tree::new(root)),
        focus,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: NodeId = NodeId(9_000_000_000);
    const SIZE: (f64, f64) = (100.0, 100.0);

    fn node(id: u64, y: f64) -> A11yNode {
        let mut n = Node::new(Role::Button);
        n.set_bounds(Rect::new(10.0, y, 50.0, y + 20.0));
        A11yNode::new(n, Id::from(id))
    }

    fn list(rows: &[(u64, f64)]) -> A11yTree {
        let rows = A11yTree::join(
            rows.iter().map(|(id, y)| A11yTree::new(vec![node(*id, *y)], vec![])),
        );
        let mut n = Node::new(Role::ScrollView);
        n.set_bounds(Rect::new(0.0, 0.0, 100.0, 100.0));
        A11yTree::node_with_child_tree(A11yNode::new(n, Id::from(1u64)), rows)
    }

    fn said(tree: A11yTree) -> Vec<(u64, Option<Rect>)> {
        let update = described(ROOT, "w", SIZE, tree, None).expect("a tree");
        let mut all: Vec<_> = update.nodes[1..]
            .iter()
            .map(|(id, n)| (id.0, n.bounds()))
            .collect();
        all.sort_by_key(|(id, _)| *id);
        all
    }

    #[test]
    fn what_is_scrolled_is_told_where_it_is_and_only_while_it_shows() {
        let rows = [(2, 0.0), (3, 30.0), (4, 90.0), (5, 130.0)];
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        let tree = list(&rows).seen_through((0.0, 40.0), view);
        assert_eq!(
            said(tree),
            [
                (1, Some(Rect::new(0.0, 0.0, 100.0, 60.0))),
                (3, Some(Rect::new(10.0, 0.0, 50.0, 10.0))),
                (4, Some(Rect::new(10.0, 50.0, 50.0, 70.0))),
                (5, Some(Rect::new(10.0, 90.0, 50.0, 100.0))),
            ]
        );
    }

    #[test]
    fn what_is_in_one_that_does_not_show_goes_with_it() {
        let mut out = node(2, 300.0);
        out.add_children(vec![Id::from(3u64).into()]);
        let tree = A11yTree::new(vec![out, node(4, 0.0)], vec![node(3, 10.0)]);
        assert_eq!(
            said(tree).iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [4]
        );
    }

    #[test]
    fn what_is_no_tree_is_not_told() {
        let tell = |tree| described(ROOT, "w", SIZE, tree, None).err();
        let with = |mut n: A11yNode, children: &[u64]| {
            n.add_children(children.iter().map(|c| Id::from(*c).into()).collect());
            n
        };
        let twice = A11yTree::new(vec![node(2, 0.0), node(2, 30.0)], vec![]);
        assert_eq!(tell(twice), Some(Wrong::Twice(NodeId(2))));
        let two = A11yTree::new(
            vec![with(node(2, 0.0), &[4]), with(node(3, 0.0), &[4])],
            vec![node(4, 0.0)],
        );
        assert_eq!(tell(two), Some(Wrong::HeldByTwo(NodeId(4))));
        // One nobody holds does not get so far, nor one that is not there.
        let orphan = A11yTree::new(vec![node(2, 0.0)], vec![node(3, 0.0)]);
        assert_eq!(tell(orphan), None);
        let lost = A11yTree::new(vec![with(node(2, 0.0), &[7])], vec![]);
        assert_eq!(tell(lost), None);
    }

    #[test]
    fn the_keyboard_is_only_told_to_be_where_it_is_seen() {
        let focus = |tree, id: u64| {
            described(ROOT, "w", SIZE, tree, Some(&Id::from(id))).unwrap().focus
        };
        assert_eq!(focus(list(&[(2, 0.0)]), 2), NodeId(2));
        assert_eq!(focus(list(&[(2, 200.0)]), 2), ROOT, "out of sight");
        assert_eq!(focus(list(&[(2, 0.0)]), 8), ROOT, "one that says nothing");
        assert_eq!(bare(ROOT, "w", SIZE).focus, ROOT);
        assert_eq!(bare(ROOT, "w", SIZE).nodes.len(), 1);
    }

    #[test]
    fn a_window_is_complete_only_if_nothing_in_it_is_silent() {
        let is_complete = |tree| {
            let update = described(ROOT, "w", SIZE, tree, None).unwrap();
            update.nodes[0].1.author_id() == Some(COMPLETE)
        };
        let rows = || list(&[(2, 0.0), (3, 30.0)]);
        assert!(is_complete(rows()) && is_complete(A11yTree::default()));
        assert_eq!(bare(ROOT, "w", SIZE).nodes[0].1.author_id(), None);
        // However deep it is, and whatever became of what is around it.
        let with = |tree| A11yTree::join([rows(), tree].into_iter());
        assert!(!is_complete(with(A11yTree::unsaid())));
        let card = A11yTree::node_with_child_tree(
            node(7, 60.0),
            with(A11yTree::unsaid()),
        );
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert!(!is_complete(card.seen_through((0.0, 0.0), view)));
    }

    /// A widget of several nodes gave its own id as a set, and the program
    /// went down with it.
    #[test]
    fn a_set_of_ids_takes_nobody_down() {
        use crate::id::Internal;
        let set = Id(Internal::Set(vec![Internal::Unique(5), Internal::Unique(6)]));
        assert_eq!(NodeId::from(A11yId::from(set)), NodeId(5));
        let none = Id(Internal::Set(vec![]));
        let _ = NodeId::from(A11yId::from(none));
    }
}
