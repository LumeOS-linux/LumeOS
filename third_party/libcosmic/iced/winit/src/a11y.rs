use crate::Control;
use crate::futures::futures::channel::mpsc;

use iced_accessibility::accesskit::{
    ActivationHandler, Node, NodeId, Rect, Role, Tree, TreeId, TreeUpdate,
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
    /// How many times a window told all there is on it.
    readings: u64,
}

struct Window {
    /// The node it was, is and will be.
    root: NodeId,
    last: Option<TreeUpdate>,
    numbers: iced_accessibility::Numbers,
    is_wrong: bool,
}

/// lume: the windows that lost the keyboard to a menu of their own: to who
/// reads them they are still the ones in use.
#[derive(Default)]
pub(crate) struct Lent(std::collections::HashSet<core::window::Id>);

impl Lent {
    /// The window has the keyboard, or no longer has it, with one of its menus
    /// open (`is_held`) or not. What there is to say of it.
    pub fn focused(
        &mut self,
        id: core::window::Id,
        is_focused: bool,
        is_held: bool,
    ) -> Option<bool> {
        if !is_focused && is_held {
            let _ = self.0.insert(id);
            return None;
        }
        let _ = self.0.remove(&id);
        Some(is_focused)
    }

    /// Whether the window is to be told as no longer in use: its menus closed,
    /// and the keyboard is not back. If it comes back, it is told again.
    pub fn is_over(&mut self, id: core::window::Id, is_held: bool) -> bool {
        !is_held && self.0.remove(&id)
    }
}

/// The window that is told of.
pub(crate) struct Frame<'a> {
    pub title: &'a str,
    /// In the program's own points.
    pub size: core::Size,
    /// How many points of the surface one of the program's is: more than one
    /// where it draws itself larger. What is told is in the surface's, from its
    /// top left corner; the monitor's scale is the compositor's to count.
    pub scale: f64,
}

/// What is on a window, and which widget has the keyboard. `None` when
/// something covers it.
pub(crate) type Seen =
    Option<(iced_accessibility::A11yTree, Option<core::widget::Id>)>;

/// lume: a popup of the window, and what is in it.
pub(crate) struct Popup {
    pub id: core::window::Id,
    /// The popup it was opened from, if it was from one.
    pub of: Option<core::window::Id>,
    /// It has the pointer and the keyboard: what is not in it is out of reach.
    pub holds: bool,
    /// Its corner from its parent's, and the middle of what it hangs from
    /// there, in the points of the surface.
    pub at: Option<(f64, f64)>,
    pub opener: (f64, f64),
    /// What was drawn of it, where it was put. `None` until then.
    pub drawn: Option<Drawn>,
}

pub(crate) struct Drawn {
    pub size: core::Size,
    /// As in [`Frame`].
    pub scale: f64,
    pub seen: Seen,
    pub covers: Vec<iced_accessibility::Over>,
}

pub(crate) fn is_held(popups: &[Popup]) -> bool {
    popups.iter().any(|p| p.holds)
}

/// The popup each widget told is in, while one holds the window.
pub(crate) fn owners(
    popups: &[Popup],
) -> HashMap<NodeId, core::window::Id> {
    let held = popups.iter().filter(|p| p.holds);
    let trees = held.filter_map(|p| {
        let (tree, _) = p.drawn.as_ref()?.seen.as_ref()?;
        Some(tree.root().iter().chain(tree.children()).map(move |n| {
            (NodeId::from(n.id().clone()), p.id)
        }))
    });
    trees.flatten().collect()
}

/// What there is to tell of a window with `popups` that hold it, for one drawn
/// at `scale`: them alone. Nothing until each one is drawn where the
/// compositor put it, nor of one that is on its way out or outlived the one it
/// was opened from: nobody knows where that is.
pub(crate) fn of_menus(popups: Vec<Popup>, scale: f64) -> Seen {
    let held: Vec<_> = popups.into_iter().filter(|p| p.holds).collect();
    let ids: Vec<_> = held.iter().map(|p| p.id).collect();
    let (mut menus, mut focus) = (Vec::with_capacity(held.len()), None);
    for popup in held {
        let of = match popup.of {
            Some(of) => Some(ids.iter().position(|id| *id == of)?),
            None => None,
        };
        let drawn = popup.drawn?;
        let (tree, has_keyboard) = drawn.seen?;
        // The last to open has it, if more than one says so.
        focus = has_keyboard.or(focus);
        let points = |length: f32| f64::from(length) * drawn.scale;
        menus.push(iced_accessibility::Menu {
            of,
            at: popup.at?,
            size: (points(drawn.size.width), points(drawn.size.height)),
            opener: popup.opener,
            tree: tree.scaled(drawn.scale),
            covers: iced_accessibility::scaled_overs(drawn.covers, drawn.scale),
        });
    }
    Some((iced_accessibility::menus(menus).scaled(1.0 / scale), focus))
}

/// What is on a window with `popups` that hold nothing: they cover what is
/// under them, and say themselves what is in them.
pub(crate) fn under(seen: Seen, popups: Vec<Popup>, scale: f64) -> Seen {
    let (mut tree, focus) = seen?;
    let mut at: HashMap<core::window::Id, (f64, f64)> = HashMap::new();
    for popup in popups {
        let from = popup.of.map_or(Some((0.0, 0.0)), |of| at.get(&of).copied());
        // Put nowhere yet, it covers nothing.
        let (Some(from), Some(to)) = (from, popup.at) else {
            continue;
        };
        let (x, y) = (from.0 + to.0, from.1 + to.1);
        let _ = at.insert(popup.id, (x, y));
        // On its way to somewhere: it is said again once it is drawn there.
        let Some(drawn) = popup.drawn else { continue };
        let by = drawn.scale;
        let place = Rect::new(
            x,
            y,
            x + f64::from(drawn.size.width) * by,
            y + f64::from(drawn.size.height) * by,
        );
        let covers = iced_accessibility::scaled_overs(drawn.covers, by)
            .into_iter()
            .filter_map(|o| o.seen_through((-x, -y), place))
            .collect();
        let covers = iced_accessibility::scaled_overs(covers, 1.0 / scale);
        // What can be used in it is told, but not in this window.
        let is_partial = drawn
            .seen
            .is_none_or(|(tree, _)| tree.is_partial() || tree.has_use());
        tree = tree.under(covers).in_part(is_partial);
    }
    Some((tree, focus))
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
        frame: &Frame<'_>,
        tree: Seen,
    ) -> Option<TreeUpdate> {
        let (mut update, _) = self.read(id, frame, tree)?;
        let window = self.windows.get_mut(&id)?;
        if window.last.as_ref() == Some(&update) {
            return None;
        }
        window.last = Some(update.clone());
        // Counted after they were compared: a new number alone is no news.
        let window = &mut update.nodes[0].1;
        if window.author_id().is_some() {
            self.readings += 1;
            window.set_author_id(format!(
                "{}:{}",
                iced_accessibility::COMPLETE,
                self.readings
            ));
        }
        Some(update)
    }

    /// The window as it is now, and whose widget each number in it is.
    fn read(
        &mut self,
        id: core::window::Id,
        frame: &Frame<'_>,
        tree: Seen,
    ) -> Option<(TreeUpdate, HashMap<NodeId, NodeId>)> {
        let window = self.windows.get_mut(&id).filter(|_| self.is_on)?;
        let root = window.root;
        let bare = || (iced_accessibility::bare(
                root,
                frame.title,
                (
                    f64::from(frame.size.width) * frame.scale,
                    f64::from(frame.size.height) * frame.scale,
                ),
            ), HashMap::new());
        let Some((tree, focus)) = tree else {
            return Some(bare());
        };
        let names = iced_accessibility::names(&tree);
        Some(
            match iced_accessibility::described(
                root,
                frame.title,
                (f64::from(frame.size.width), f64::from(frame.size.height)),
                tree,
                focus.as_ref(),
            ) {
                Ok(mut update) => {
                    for (_, node) in &mut update.nodes {
                        if let Some(b) = node.bounds() {
                            let by = frame.scale;
                            node.set_bounds(Rect::new(
                                b.x0 * by,
                                b.y0 * by,
                                b.x1 * by,
                                b.y1 * by,
                            ));
                        }
                    }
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
        frame: &Frame<'_>,
        tree: Seen,
        asked: NodeId,
    ) -> Option<NodeId> {
        self.read(id, frame, tree)?.1.get(&asked).copied()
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
    use iced_accessibility::{A11yNode, A11yTree};

    const ROOT: u64 = 9_000_000_000;
    const W: Frame<'static> = Frame {
        title: "w",
        size: core::Size::new(100.0, 100.0),
        scale: 1.0,
    };
    const OTHER: Frame<'static> = Frame { title: "other", ..W };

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
        assert_eq!(said.tell(id, &W, tree(&[2])), None);
        said.turn(true);
        let first = said.tell(id, &W, tree(&[2])).expect("all of it");
        assert_eq!(first.nodes.len(), 2);
        for _ in 0..1000 {
            assert_eq!(said.tell(id, &W, tree(&[2])), None);
        }
        assert!(said.tell(id, &W, tree(&[2, 3])).is_some());
        assert!(said.tell(id, &OTHER, tree(&[2, 3])).is_some());
        // Off and on: from the beginning, and the same window. The button has
        // another number: there was another beside it since.
        said.turn(false);
        assert_eq!(said.tell(id, &W, tree(&[2])), None);
        said.turn(true);
        let again = said.tell(id, &W, tree(&[2])).expect("all of it");
        assert_eq!(again.nodes.len(), first.nodes.len());
        assert_eq!(again.nodes[0].0, first.nodes[0].0);
        assert_eq!(again.nodes[1].1, first.nodes[1].1);
        assert_ne!(again.nodes[1].0, first.nodes[1].0);
        // Another reading, and it says so.
        let reading = |update: &TreeUpdate| {
            update.nodes[0].1.author_id().unwrap().to_string()
        };
        assert!(reading(&first).starts_with(iced_accessibility::COMPLETE));
        assert_ne!(reading(&again), reading(&first));
    }

    /// Whoever asks again finds what did not change by the number it had, and
    /// by an old one nobody.
    #[test]
    fn off_and_on_keeps_what_is_the_same_and_only_that() {
        let (mut said, id) = open();
        said.turn(true);
        let button = |update: Option<TreeUpdate>| update.unwrap().nodes[1].0;
        let first = button(said.tell(id, &W, tree(&[2])));
        said.turn(false);
        said.turn(true);
        assert_eq!(button(said.tell(id, &W, tree(&[2]))), first);
        // Changed while nobody looked, and back: another, and the old is no one.
        let _ = said.tell(id, &W, tree(&[2, 3]));
        said.turn(false);
        said.turn(true);
        let now = button(said.tell(id, &W, tree(&[2])));
        assert_ne!(now, first);
        assert_eq!(said.whose(id, &W, tree(&[2]), first), None);
        assert_eq!(said.whose(id, &W, tree(&[2]), now), Some(NodeId(2)));
    }

    /// A program that draws itself larger is clicked where it is seen.
    #[test]
    fn places_are_in_the_points_of_the_surface() {
        let (mut said, id) = open();
        said.turn(true);
        let larger = Frame { scale: 1.25, ..W };
        let update = said.tell(id, &larger, tree(&[2])).unwrap();
        assert_eq!(
            update.nodes[1].1.bounds(),
            Some(Rect::new(0.0, 0.0, 12.5, 12.5))
        );
        let whole = Some(Rect::new(0.0, 0.0, 125.0, 125.0));
        assert_eq!(update.nodes[0].1.bounds(), whole);
        let covered = said.tell(id, &larger, None).unwrap();
        assert_eq!(covered.nodes[0].1.bounds(), whole);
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
        let first = said.tell(id, &W, rows(&["a", "b"])).unwrap();
        let delete_a = first.nodes.iter().find(|(_, n)| n.role() == Role::Button).unwrap().0;
        assert_eq!(said.whose(id, &W, rows(&["a", "b"]), delete_a), Some(NodeId(2)));
        // Gone since it was told, with no frame in between.
        assert_eq!(said.whose(id, &W, rows(&["b"]), delete_a), None);
        assert!(said.tell(id, &W, rows(&["b"])).is_some());
        assert_eq!(said.whose(id, &W, rows(&["b"]), delete_a), None);
    }

    /// Told before a menu opened over it, and asked for after.
    #[test]
    fn what_is_asked_of_a_button_under_a_menu_is_of_nobody() {
        use iced_accessibility::{Cover, Over};
        let (mut said, id) = open();
        said.turn(true);
        let first = said.tell(id, &W, tree(&[2])).unwrap();
        let button = first.nodes[1].0;
        let under = || {
            let (below, focus) = tree(&[2])?;
            let menu = vec![Over::new(0.0, 0.0, 50.0, 50.0, Cover::Taken)];
            let layers = [(below, vec![]), (A11yTree::default(), menu)];
            Some((A11yTree::layers(layers.into_iter()), focus))
        };
        assert_eq!(said.whose(id, &W, under(), button), None);
        assert_eq!(said.tell(id, &W, under()).unwrap().nodes.len(), 1);
    }

    #[test]
    fn a_window_is_in_use_while_its_own_menu_has_the_keyboard() {
        let [id, other] = std::array::from_fn(|_| core::window::Id::unique());
        let mut lent = Lent::default();
        assert_eq!(lent.focused(id, true, false), Some(true));
        // A menu opens and takes it: nothing is said, till it closes.
        assert_eq!(lent.focused(id, false, true), None);
        assert!(!lent.is_over(id, true));
        assert!(!lent.is_over(other, false));
        assert!(lent.is_over(id, false));
        assert!(!lent.is_over(id, false), "once");
        // It is given back.
        assert_eq!(lent.focused(id, false, true), None);
        assert_eq!(lent.focused(id, true, false), Some(true));
        assert!(!lent.is_over(id, false));
        // To another program, with no menu open.
        assert_eq!(lent.focused(id, false, false), Some(false));
    }

    /// A popup with these buttons, a row of 20 points each.
    fn popup(at: (f64, f64), scale: f64, ids: &[u64]) -> Popup {
        let nodes = ids.iter().enumerate().map(|(i, id)| {
            let mut node = Node::new(Role::Button);
            let y = i as f64 * 20.0;
            node.set_bounds(Rect::new(0.0, y, 80.0, y + 20.0));
            node.set_label(format!("item {id}"));
            node.add_action(iced_accessibility::accesskit::Action::Click);
            A11yNode::new(node, core::widget::Id::from(*id))
        });
        let tree = A11yTree::new(nodes.collect(), Vec::new());
        let size = core::Size::new(80.0, ids.len() as f32 * 20.0);
        let covers = vec![iced_accessibility::Over::new(
            0.0,
            0.0,
            size.width,
            size.height,
            iced_accessibility::Cover::Taken,
        )];
        Popup {
            id: core::window::Id::unique(),
            of: None,
            holds: true,
            at: Some(at),
            opener: (10.0, 10.0),
            drawn: Some(Drawn { size, scale, seen: Some((tree, None)), covers }),
        }
    }

    /// Both windows drawn larger: the middle of each item is where it is seen.
    #[test]
    fn a_menu_is_told_in_its_window_in_the_points_of_the_surface() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let (mut said, id) = open();
            said.turn(true);
            let larger = Frame { scale, ..W };
            let mut sub = popup((80.0 * scale, 20.0 * scale), scale, &[7]);
            let menu = popup((90.0, -30.0), scale, &[2, 3]);
            sub.of = Some(menu.id);
            sub.opener = (40.0 * scale, 30.0 * scale);
            let popups = vec![menu, sub];
            assert!(is_held(&popups));
            let update = said
                .tell(id, &larger, of_menus(popups, scale))
                .expect("told");
            let window = &update.nodes[0].1;
            assert_eq!(
                window.bounds(),
                Some(Rect::new(0.0, 0.0, 100.0 * scale, 100.0 * scale))
            );
            assert!(window.author_id().is_some());
            let middle = |label: &str| {
                let of_it = |n: &&(NodeId, Node)| n.1.label() == Some(label);
                let b = update.nodes.iter().find(of_it).unwrap().1.bounds();
                let b = b.unwrap();
                ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0)
            };
            let is_at = |label, x: f64, y: f64| {
                let at = middle(label);
                assert!(
                    (at.0 - x).abs() < 1e-6 && (at.1 - y).abs() < 1e-6,
                    "{label} at {at:?} and not {x}, {y}, by {scale}"
                );
            };
            is_at("item 3", 90.0 + 40.0 * scale, -30.0 + 30.0 * scale);
            is_at("item 7", 90.0 + 120.0 * scale, -30.0 + 30.0 * scale);
        }
    }

    #[test]
    fn a_menu_not_drawn_where_it_was_put_leaves_the_window_bare() {
        let (mut said, id) = open();
        said.turn(true);
        let bare = said.tell(id, &W, None).unwrap();
        let mut late = popup((0.0, 0.0), 1.0, &[7]);
        late.drawn = None;
        let ready = popup((0.0, 0.0), 1.0, &[2]);
        for popups in [vec![late], {
            let mut nowhere = popup((0.0, 0.0), 1.0, &[7]);
            nowhere.at = None;
            vec![ready, nowhere]
        }] {
            assert!(is_held(&popups));
            assert_eq!(said.tell(id, &W, of_menus(popups, 1.0)), None);
        }
        assert_eq!(bare.nodes.len(), 1);
        assert_eq!(bare.nodes[0].1.author_id(), None);
    }

    /// Counted from the window's corner, it would be told where it is not.
    #[test]
    fn a_submenu_with_no_menu_leaves_the_window_bare() {
        let (mut said, id) = open();
        said.turn(true);
        let _ = said.tell(id, &W, None).unwrap();
        let menu = popup((30.0, 30.0), 1.0, &[2]);
        let mut sub = popup((80.0, 0.0), 1.0, &[7]);
        sub.of = Some(menu.id);
        drop(menu);
        assert_eq!(said.tell(id, &W, of_menus(vec![sub], 1.0)), None);
    }

    /// What was told while it was open, and asked for after it closed.
    #[test]
    fn what_is_asked_of_an_item_of_a_closed_menu_is_of_nobody() {
        let (mut said, id) = open();
        said.turn(true);
        let first = popup((0.0, 0.0), 1.0, &[2, 3]);
        let popup_id = first.id;
        let popups = vec![first];
        let owners = owners(&popups);
        let update = said.tell(id, &W, of_menus(popups, 1.0)).unwrap();
        let item = update
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("item 3"))
            .unwrap()
            .0;
        let again = || {
            let mut again = popup((0.0, 0.0), 1.0, &[2, 3]);
            again.id = popup_id;
            of_menus(vec![again], 1.0)
        };
        let widget = said.whose(id, &W, again(), item).unwrap();
        assert_eq!(widget, NodeId(3));
        assert_eq!(owners.get(&widget), Some(&popup_id));
        // The menu itself is no widget of anybody.
        let menu = update.nodes[0].1.children()[0];
        let menu = said.whose(id, &W, again(), menu).unwrap();
        assert_eq!(owners.get(&menu), None);
        assert_eq!(said.whose(id, &W, tree(&[5]), item), None);
        assert!(said.tell(id, &W, tree(&[5])).is_some());
        assert_eq!(said.whose(id, &W, again(), item), None, "another one opened");
    }

    #[test]
    fn a_popup_that_holds_nothing_only_covers() {
        let (mut said, id) = open();
        said.turn(true);
        let mut tip = popup((0.0, 0.0), 1.0, &[]);
        tip.holds = false;
        let drawn = tip.drawn.as_mut().unwrap();
        drawn.size = core::Size::new(80.0, 20.0);
        drawn.covers = vec![iced_accessibility::Over::new(
            0.0,
            0.0,
            80.0,
            20.0,
            iced_accessibility::Cover::Taken,
        )];
        assert!(!is_held(std::slice::from_ref(&tip)));
        let window = || popup((0.0, 0.0), 1.0, &[2, 3]).drawn.unwrap().seen;
        let update = said.tell(id, &W, under(window(), vec![tip], 1.0)).unwrap();
        let labels: Vec<_> =
            update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
        assert_eq!(labels, ["w", "item 3"]);
        assert!(update.nodes[0].1.author_id().is_some());
        // With something to use in it, that is not told here.
        let mut panel = popup((0.0, 0.0), 1.0, &[8]);
        panel.holds = false;
        let update =
            said.tell(id, &W, under(window(), vec![panel], 1.0)).unwrap();
        assert_eq!(update.nodes[0].1.author_id(), None);
    }

    #[test]
    fn nothing_is_asked_of_what_is_covered() {
        let (mut said, id) = open();
        said.turn(true);
        let first = said.tell(id, &W, tree(&[2])).unwrap();
        let button = first.nodes[1].0;
        assert_eq!(said.whose(id, &W, tree(&[2]), button), Some(NodeId(2)));
        // Something over the window, then a tree that is none.
        for silent in [None, tree(&[2, 2])] {
            assert_eq!(said.whose(id, &W, silent.clone(), button), None);
            let update = said.tell(id, &W, silent);
            assert!(update.is_none_or(|update| update.nodes.len() == 1));
        }
        said.turn(false);
        assert_eq!(said.whose(id, &W, tree(&[2]), button), None);
        said.turn(true);
        said.keep(|_| false);
        assert_eq!(said.tell(id, &W, tree(&[2])), None);
    }
}
