use crate::Control;
use crate::futures::futures::channel::mpsc;

use iced_accessibility::accesskit::{
    ActivationHandler, Node, NodeId, Role, Tree, TreeId, TreeUpdate,
};
use iced_accessibility::accesskit_winit::Adapter;
use iced_runtime::core;

use std::collections::HashMap;

/// lume: what each window last said of itself, while somebody asks.
///
/// The one who does turns on `ScreenReaderEnabled` of `org.a11y.Status`, on
/// the session's bus, and turns it off when done: nothing here is a setting.
#[derive(Default)]
pub(crate) struct Said {
    is_on: bool,
    windows: HashMap<core::window::Id, Window>,
    /// The last number given to a thing: none is given twice.
    next: u64,
}

struct Window {
    /// The node it was, is and will be.
    root: NodeId,
    last: Option<TreeUpdate>,
    numbers: iced_accessibility::Numbers,
    is_wrong: bool,
}

/// What is on a window, and which widget has the keyboard. `None` when
/// something covers it.
pub(crate) type Seen =
    Option<(iced_accessibility::A11yTree, Option<core::widget::Id>)>;

impl Said {
    pub fn is_on(&self) -> bool {
        self.is_on
    }

    /// Somebody asks, or no longer does. All is told again: whoever asks now
    /// was told nothing before.
    pub fn turn(&mut self, on: bool) {
        self.is_on = on;
        for window in self.windows.values_mut() {
            window.last = None;
        }
    }

    pub fn opened(&mut self, id: core::window::Id, root: u64) {
        let _ = self.windows.insert(
            id,
            Window {
                root: NodeId(root),
                last: None,
                numbers: iced_accessibility::Numbers::default(),
                is_wrong: false,
            },
        );
    }

    pub fn keep(&mut self, is_there: impl Fn(core::window::Id) -> bool) {
        self.windows.retain(|id, _| is_there(*id));
    }

    /// What has to be told of the window now: nothing, if it is as it was.
    /// With no `tree` it says only that it is there.
    pub fn tell(
        &mut self,
        id: core::window::Id,
        title: &str,
        size: core::Size,
        tree: Seen,
    ) -> Option<TreeUpdate> {
        let (update, _) = self.read(id, title, size, tree)?;
        let window = self.windows.get_mut(&id)?;
        if window.last.as_ref() == Some(&update) {
            return None;
        }
        window.last = Some(update.clone());
        Some(update)
    }

    /// The window as it is now, and whose widget each number in it is.
    fn read(
        &mut self,
        id: core::window::Id,
        title: &str,
        size: core::Size,
        tree: Seen,
    ) -> Option<(TreeUpdate, HashMap<NodeId, NodeId>)> {
        let window = self.windows.get_mut(&id).filter(|_| self.is_on)?;
        let root = window.root;
        let bare = || (iced_accessibility::bare(root, title), HashMap::new());
        let Some((tree, focus)) = tree else {
            return Some(bare());
        };
        let names = iced_accessibility::names(&tree);
        Some(
            match iced_accessibility::described(
                root,
                title,
                (f64::from(size.width), f64::from(size.height)),
                tree,
                focus.as_ref(),
            ) {
                Ok(update) => {
                    window.numbers.put(update, &names, &mut self.next)
                }
                Err(wrong) => {
                    if !std::mem::replace(&mut window.is_wrong, true) {
                        log::warn!(
                            "accessibility: nothing is told of a window: \
                             {wrong:?}"
                        );
                    }
                    bare()
                }
            },
        )
    }

    /// The widget that is now the thing `asked` for, if it is still there, as
    /// it was told, and nothing covers it. `tree` is of this very moment: what
    /// came since the last frame counts.
    pub fn whose(
        &mut self,
        id: core::window::Id,
        title: &str,
        size: core::Size,
        tree: Seen,
        asked: NodeId,
    ) -> Option<NodeId> {
        self.read(id, title, size, tree)?.1.get(&asked).copied()
    }
}

/// Gives the keyboard to the widget with this number, and takes it from the
/// others. Run twice: the first time only looks whether it can have it.
pub(crate) struct GiveFocus {
    target: core::widget::Id,
    is_there: bool,
}

impl GiveFocus {
    pub fn to(node: NodeId) -> Self {
        Self {
            target: core::widget::Id::from(node.0),
            is_there: false,
        }
    }

    pub fn is_there(&self) -> bool {
        self.is_there
    }
}

impl core::widget::Operation for GiveFocus {
    fn focusable(
        &mut self,
        id: Option<&core::widget::Id>,
        _bounds: core::Rectangle,
        state: &mut dyn core::widget::operation::Focusable,
    ) {
        // What was asked for has the number alone, also for an id with a name.
        let is_it = id
            .is_some_and(|id| core::id::IdEq::eq(id, &self.target));
        if self.is_there {
            if is_it {
                state.focus();
            } else {
                state.unfocus();
            }
        }
        if is_it {
            self.is_there = true;
        }
    }

    fn traverse(
        &mut self,
        operate: &mut dyn FnMut(&mut dyn core::widget::Operation),
    ) {
        operate(self);
    }
}

pub struct WinitActivationHandler {
    pub proxy: mpsc::UnboundedSender<Control>,
    pub title: String,
    /// lume: the window's node, the same each time somebody asks.
    pub root: u64,
}

impl ActivationHandler for WinitActivationHandler {
    fn request_initial_tree(
        &mut self,
    ) -> Option<iced_accessibility::accesskit::TreeUpdate> {
        let _ = self
            .proxy
            .unbounded_send(Control::AccessibilityEnabled(true));
        let mut node = Node::new(Role::Window);
        node.set_label(self.title.clone());
        let root = NodeId(self.root);
        Some(TreeUpdate {
            tree_id: TreeId::ROOT,
            nodes: vec![(root, node)],
            tree: Some(Tree::new(root)),
            focus: root,
        })
    }
}

pub struct WinitActionHandler {
    pub id: core::window::Id,
    pub proxy: mpsc::UnboundedSender<Control>,
}

impl iced_accessibility::accesskit::ActionHandler for WinitActionHandler {
    fn do_action(
        &mut self,
        request: iced_accessibility::accesskit::ActionRequest,
    ) {
        let _ = self
            .proxy
            .unbounded_send(Control::Accessibility(self.id, request));
    }
}

pub struct WinitDeactivationHandler {
    pub proxy: mpsc::UnboundedSender<Control>,
}

impl iced_accessibility::accesskit::DeactivationHandler
    for WinitDeactivationHandler
{
    fn deactivate_accessibility(&mut self) {
        let _ = self
            .proxy
            .unbounded_send(Control::AccessibilityEnabled(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_accessibility::accesskit::Rect;
    use iced_accessibility::{A11yNode, A11yTree};

    const ROOT: u64 = 9_000_000_000;
    const SIZE: core::Size = core::Size::new(100.0, 100.0);

    fn tree(ids: &[u64]) -> Seen {
        let nodes = ids.iter().map(|id| {
            let mut node = Node::new(Role::Button);
            node.set_bounds(Rect::new(0.0, 0.0, 10.0, 10.0));
            A11yNode::new(node, core::widget::Id::from(*id))
        });
        Some((A11yTree::new(nodes.collect(), Vec::new()), None))
    }

    fn open() -> (Said, core::window::Id) {
        let (mut said, id) = (Said::default(), core::window::Id::unique());
        said.opened(id, ROOT);
        (said, id)
    }

    #[test]
    fn nothing_is_told_until_asked_nor_twice() {
        let (mut said, id) = open();
        assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), None);
        said.turn(true);
        let first = said.tell(id, "w", SIZE, tree(&[2])).expect("all of it");
        assert_eq!(first.nodes.len(), 2);
        for _ in 0..1000 {
            assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), None);
        }
        assert!(said.tell(id, "w", SIZE, tree(&[2, 3])).is_some());
        assert!(said.tell(id, "other", SIZE, tree(&[2, 3])).is_some());
        // Off and on: from the beginning, and the same window.
        said.turn(false);
        assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), None);
        said.turn(true);
        assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), Some(first));
    }

    /// The rows of a list with no names: each its words and its button.
    fn rows(files: &[&str]) -> Seen {
        let nodes = files.iter().enumerate().flat_map(|(i, file)| {
            let of = |role, words: &str, id| {
                let mut node = Node::new(role);
                node.set_bounds(Rect::new(0.0, 0.0, 10.0, 10.0));
                node.set_label(words);
                A11yNode::new(node, core::widget::Id::from(id))
            };
            let i = i as u64 * 2;
            [of(Role::Label, file, i + 1), of(Role::Button, "Delete", i + 2)]
        });
        Some((A11yTree::new(nodes.collect(), Vec::new()), None))
    }

    #[test]
    fn what_was_asked_of_a_row_is_not_done_to_the_one_in_its_place() {
        let (mut said, id) = open();
        said.turn(true);
        let first = said.tell(id, "w", SIZE, rows(&["a", "b"])).unwrap();
        let delete_a = first.nodes.iter().find(|(_, n)| n.role() == Role::Button).unwrap().0;
        assert_eq!(said.whose(id, "w", SIZE, rows(&["a", "b"]), delete_a), Some(NodeId(2)));
        // Gone since it was told, with no frame in between.
        assert_eq!(said.whose(id, "w", SIZE, rows(&["b"]), delete_a), None);
        assert!(said.tell(id, "w", SIZE, rows(&["b"])).is_some());
        assert_eq!(said.whose(id, "w", SIZE, rows(&["b"]), delete_a), None);
    }

    #[test]
    fn nothing_is_asked_of_what_is_covered() {
        let (mut said, id) = open();
        said.turn(true);
        let first = said.tell(id, "w", SIZE, tree(&[2])).unwrap();
        let button = first.nodes[1].0;
        assert_eq!(said.whose(id, "w", SIZE, tree(&[2]), button), Some(NodeId(2)));
        // Something over the window, then a tree that is none.
        for silent in [None, tree(&[2, 2])] {
            assert_eq!(said.whose(id, "w", SIZE, silent.clone(), button), None);
            let update = said.tell(id, "w", SIZE, silent);
            assert!(update.is_none_or(|update| update.nodes.len() == 1));
        }
        said.turn(false);
        assert_eq!(said.whose(id, "w", SIZE, tree(&[2]), button), None);
        said.turn(true);
        said.keep(|_| false);
        assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), None);
    }
}
