use crate::Control;
use crate::futures::futures::channel::mpsc;

use iced_accessibility::accesskit::{
    ActivationHandler, Node, NodeId, Role, Tree, TreeId, TreeUpdate,
};
use iced_accessibility::accesskit_winit::Adapter;
use iced_runtime::core;

use std::collections::{HashMap, HashSet};

/// lume: what each window last said of itself, while somebody asks.
///
/// The one who does turns on `ScreenReaderEnabled` of `org.a11y.Status`, on
/// the session's bus, and turns it off when done: nothing here is a setting.
#[derive(Default)]
pub(crate) struct Said {
    is_on: bool,
    windows: HashMap<core::window::Id, Window>,
}

struct Window {
    /// The node it was, is and will be.
    root: NodeId,
    last: Option<TreeUpdate>,
    is_wrong: bool,
}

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
        tree: Option<(iced_accessibility::A11yTree, Option<core::widget::Id>)>,
    ) -> Option<TreeUpdate> {
        let window = self.windows.get_mut(&id).filter(|_| self.is_on)?;
        let bare = || iced_accessibility::bare(window.root, title);
        let update = match tree {
            None => bare(),
            Some((tree, focus)) => iced_accessibility::described(
                window.root,
                title,
                (f64::from(size.width), f64::from(size.height)),
                tree,
                focus.as_ref(),
            )
            .unwrap_or_else(|wrong| {
                if !std::mem::replace(&mut window.is_wrong, true) {
                    log::warn!(
                        "accessibility: nothing is told of a window: {wrong:?}"
                    );
                }
                bare()
            }),
        };
        if window.last.as_ref() == Some(&update) {
            return None;
        }
        window.last = Some(update.clone());
        Some(update)
    }

    /// Whether the node is one the window told of last.
    pub fn knows(&self, id: core::window::Id, node: NodeId) -> bool {
        self.is_on
            && self
                .windows
                .get(&id)
                .and_then(|window| window.last.as_ref())
                .is_some_and(|last| last.nodes.iter().any(|(n, _)| *n == node))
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

    type Tree = Option<(A11yTree, Option<core::widget::Id>)>;

    fn tree(ids: &[u64]) -> Tree {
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

    #[test]
    fn only_what_is_told_of_now_can_be_asked() {
        let (mut said, id) = open();
        said.turn(true);
        let _ = said.tell(id, "w", SIZE, tree(&[2]));
        assert!(said.knows(id, NodeId(2)) && !said.knows(id, NodeId(3)));
        // Something over the window, then a tree that is none.
        for silent in [None, tree(&[2, 2])] {
            let update = said.tell(id, "w", SIZE, silent);
            assert!(update.is_none_or(|update| update.nodes.len() == 1));
            assert!(!said.knows(id, NodeId(2)));
        }
        said.keep(|_| false);
        assert_eq!(said.tell(id, "w", SIZE, tree(&[2])), None);
    }
}
