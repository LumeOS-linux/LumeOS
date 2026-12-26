//! lume: numbers that are of a thing, and not of where it is.
//!
//! The number of a widget with no name is of its place: with the first row of
//! a list gone, the button of the second has the number the first one's had,
//! and what was asked of the one would be done to the other. One with a name
//! has the same number in every view, and two windows may each have one of
//! that name. Neither is told: each thing gets a number of its own, never
//! given to another.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use accesskit::{Node, NodeId, TreeUpdate};

use crate::id::Internal;
use crate::{A11yId, A11yTree};

/// What makes a thing the one it was.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Thing {
    /// Its name, in what it is in.
    Named(NodeId, String),
    /// Its place, while every word around it is the same. What it is in goes
    /// as far as the nearest thing with a name.
    Placed(NodeId, u64, NodeId),
}

/// The numbers told of one window's things.
#[derive(Debug, Default)]
pub struct Numbers {
    of: HashMap<Thing, NodeId>,
}

/// The names in a tree, by the number they have in it: the id a widget was
/// given, or the one its node says (`author_id`), for what is one thing
/// wherever it is and is no id of the program's.
#[must_use]
pub fn names(tree: &A11yTree) -> HashMap<NodeId, String> {
    tree.root()
        .iter()
        .chain(tree.children())
        .filter_map(|n| match n.id() {
            _ if n.node().author_id().is_some_and(|name| !name.is_empty()) => {
                let name = n.node().author_id()?.to_string();
                Some((crate::described::number(n.id()), name))
            }
            A11yId::Widget(crate::Id(Internal::Custom(_, name))) => {
                Some((crate::described::number(n.id()), name.to_string()))
            }
            _ => None,
        })
        .collect()
}

impl Numbers {
    /// `update`, a whole and good tree, with the numbers of its things in the
    /// place of the widgets', and whose widget each number is now. `next` is
    /// the last number there was.
    #[must_use]
    pub fn put(
        &mut self,
        update: TreeUpdate,
        names: &HashMap<NodeId, String>,
        next: &mut u64,
    ) -> (TreeUpdate, HashMap<NodeId, NodeId>) {
        let TreeUpdate {
            tree_id,
            nodes,
            tree,
            focus,
        } = update;
        let Some(root) = nodes.first().map(|(id, _)| *id) else {
            return (
                TreeUpdate {
                    tree_id,
                    nodes,
                    tree,
                    focus,
                },
                HashMap::new(),
            );
        };
        let of: HashMap<NodeId, &Node> =
            nodes.iter().map(|(id, n)| (*id, n)).collect();

        let mut told = HashMap::from([(root, root)]);
        let mut now = HashMap::new();
        // Each with a name begins a scope of its own, read before what is in it.
        let mut scopes = vec![root];
        while let Some(scope) = scopes.pop() {
            let mut inside = Vec::new();
            let mut next_in: Vec<NodeId> =
                of[&scope].children().iter().rev().copied().collect();
            while let Some(id) = next_in.pop() {
                inside.push(id);
                if !names.contains_key(&id) {
                    next_in.extend(of[&id].children().iter().rev());
                }
            }
            let (mut seen, mut twice) = (HashSet::new(), HashSet::new());
            let mut words = DefaultHasher::new();
            for id in &inside {
                let node = of[id];
                std::mem::discriminant(&node.role()).hash(&mut words);
                node.label().hash(&mut words);
                node.value().hash(&mut words);
                let name = names.get(id);
                name.hash(&mut words);
                if let Some(name) = name {
                    if !seen.insert(name) {
                        let _ = twice.insert(name);
                    }
                }
            }
            let words = words.finish();
            let scope_told = told[&scope];
            for id in inside {
                let thing = match names.get(&id) {
                    // Two of one name are told apart by nothing but their place.
                    Some(name) if !twice.contains(name) => {
                        Thing::Named(scope_told, name.clone())
                    }
                    // Counted down, where no widget's number gets to.
                    Some(_) => Thing::Placed(
                        scope_told,
                        words,
                        NodeId(u64::MAX - now.len() as u64),
                    ),
                    None => Thing::Placed(scope_told, words, id),
                };
                let number = *self.of.entry(thing).or_insert_with(|| {
                    *next += 1;
                    NodeId(*next)
                });
                let _ = told.insert(id, number);
                let _ = now.insert(number, id);
                if names.contains_key(&id) {
                    scopes.push(id);
                }
            }
        }
        // What is gone does not come back with its number.
        self.of.retain(|_, number| now.contains_key(number));

        let all = |ids: &[NodeId]| -> Vec<NodeId> {
            ids.iter().filter_map(|id| told.get(id).copied()).collect()
        };
        let nodes = nodes
            .iter()
            .map(|(id, node)| {
                let mut node = node.clone();
                // Of use here alone, but for the window's own.
                if *id != root {
                    node.clear_author_id();
                }
                let children = all(node.children());
                node.set_children(children);
                for (ids, set, clear) in [
                    (
                        all(node.labelled_by()),
                        Node::set_labelled_by as fn(&mut Node, Vec<NodeId>),
                        Node::clear_labelled_by as fn(&mut Node),
                    ),
                    (
                        all(node.described_by()),
                        Node::set_described_by,
                        Node::clear_described_by,
                    ),
                    (
                        all(node.controls()),
                        Node::set_controls,
                        Node::clear_controls,
                    ),
                ] {
                    if ids.is_empty() {
                        clear(&mut node);
                    } else {
                        set(&mut node, ids);
                    }
                }
                (told[id], node)
            })
            .collect();
        (
            TreeUpdate {
                tree_id,
                nodes,
                tree,
                focus: told.get(&focus).copied().unwrap_or(root),
            },
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{A11yNode, Id, described};
    use accesskit::{Rect, Role};

    const ROOT: NodeId = NodeId(9_000_000_000);

    fn node(role: Role, words: &str, id: Id) -> A11yTree {
        let mut n = Node::new(role);
        n.set_bounds(Rect::new(0.0, 0.0, 10.0, 10.0));
        n.set_label(words);
        A11yTree::leaf(n, id)
    }

    struct Window {
        numbers: Numbers,
        next: u64,
    }

    impl Window {
        fn new() -> Self {
            Self {
                numbers: Numbers::default(),
                next: 0,
            }
        }

        /// The number of each button, and the widget it is of.
        fn say(&mut self, tree: A11yTree) -> Vec<(u64, u64)> {
            let names = names(&tree);
            let update =
                described(ROOT, "w", (99.0, 99.0), tree, None).unwrap();
            let (update, now) = self.numbers.put(update, &names, &mut self.next);
            update
                .nodes
                .iter()
                .filter(|(_, n)| n.role() == Role::Button)
                .map(|(id, _)| (id.0, now[id].0))
                .collect()
        }
    }

    /// Far from what [`Id::new`] counts: in a program all of them are of that
    /// one count, and no two are the same.
    const PLACES: u64 = 1_000_000;

    /// Rows as a list with no names has them: numbered by their place.
    fn placed(rows: &[&str]) -> A11yTree {
        A11yTree::join(rows.iter().enumerate().flat_map(|(i, file)| {
            let i = PLACES + i as u64 * 2;
            [
                node(Role::Label, file, Id::from(i + 1)),
                node(Role::Button, "Delete", Id::from(i + 2)),
            ]
        }))
    }

    /// Rows with the name of their file.
    fn named(rows: &[&'static str]) -> A11yTree {
        A11yTree::join(rows.iter().map(|file| {
            let id = Id::new(*file);
            let row = node(Role::GenericContainer, "", id);
            let row = row.root()[0].clone();
            A11yTree::node_with_child_tree(row, placed(&[file]))
        }))
    }

    #[test]
    fn a_row_gone_does_not_give_its_number_to_the_next() {
        let mut w = Window::new();
        let before = w.say(placed(&["a", "b"]));
        let after = w.say(placed(&["b"]));
        // The same widget number, and another thing.
        assert_eq!(before[0].1, after[0].1);
        assert!(before.iter().all(|(told, _)| *told != after[0].0));
        // Nor the only one there is, when it is another's.
        assert_ne!(w.say(placed(&["c"]))[0].0, after[0].0);
        // Nor does it come back.
        let again = w.say(placed(&["a", "b"]));
        assert!(before.iter().all(|b| again.iter().all(|a| a.0 != b.0)));
    }

    #[test]
    fn what_did_not_change_keeps_its_number() {
        let mut w = Window::new();
        let first = w.say(placed(&["a", "b"]));
        for _ in 0..3 {
            assert_eq!(w.say(placed(&["a", "b"])), first);
        }
    }

    #[test]
    fn a_thing_with_a_name_is_the_same_wherever_it_goes() {
        let button = |file: &'static str| {
            let row = node(Role::Button, file, Id::new(file));
            row.root()[0].clone()
        };
        let list = |files: &[&'static str]| {
            A11yTree::new(files.iter().map(|f| button(f)).collect(), vec![])
        };
        let mut w = Window::new();
        let first = w.say(list(&["a", "b", "c"]));
        let redrawn = w.say(list(&["a", "b", "c"]));
        assert_eq!(told(&first), told(&redrawn));
        assert_eq!(first, redrawn, "and so is the widget that hears of it");
        assert_eq!(told(&w.say(list(&["c", "b"]))), [first[2].0, first[1].0]);
        // Two of one name are nobody in particular, and nothing is told.
        let twice = described(ROOT, "w", (99.0, 99.0), list(&["b", "b"]), None);
        assert!(matches!(twice, Err(crate::described::Wrong::Twice(_))));
    }

    /// A row of files: the id is the widget's own, and the file is its node's.
    #[test]
    fn a_name_the_node_says_does_as_the_id_s() {
        let row = |file: &str, place: u64| {
            let mut tree = node(Role::Button, "open", Id::from(PLACES + place));
            tree.root_mut()[0].node_mut().set_author_id(file);
            tree
        };
        let mut w = Window::new();
        let first = w.say(A11yTree::join([row("/a", 1), row("/b", 2)].into_iter()));
        let after = w.say(row("/b", 1));
        assert_eq!(after, [(first[1].0, PLACES + 1)]);
        // Two that say the same are nobody in particular.
        let twice = w.say(A11yTree::join([row("/b", 1), row("/b", 2)].into_iter()));
        assert!(twice.iter().all(|t| t.0 != after[0].0));
    }

    /// The price of it: beside a clock, what has no name is another at every
    /// tick, and what was asked of it is lost. With a name it is the same.
    #[test]
    fn beside_words_that_change_only_a_name_lasts() {
        let clock = |time: &str| node(Role::Label, time, Id::from(PLACES + 1));
        let mut w = Window::new();
        let mut at = |time: &str, id: Id| {
            let button = node(Role::Button, "Pause", id);
            w.say(A11yTree::join([clock(time), button].into_iter()))[0].0
        };
        let placed = || Id::from(PLACES + 2);
        assert_ne!(at("0:01", placed()), at("0:02", placed()));
        assert_eq!(at("0:03", Id::new("pause")), at("0:04", Id::new("pause")));
    }

    fn told(all: &[(u64, u64)]) -> Vec<u64> {
        all.iter().map(|(told, _)| *told).collect()
    }

    /// What is in a named row goes with it, whatever is said of the others.
    #[test]
    fn a_name_keeps_what_is_in_it_apart_from_the_rest() {
        let mut w = Window::new();
        let before = w.say(named(&["a"]));
        let status = || node(Role::Label, "1 file", Id::from(PLACES + 500));
        let after = w.say(A11yTree::join([named(&["a"]), status()].into_iter()));
        assert_eq!(told(&before), told(&after));
        assert_ne!(told(&w.say(named(&["b"]))), told(&after));
    }
}
