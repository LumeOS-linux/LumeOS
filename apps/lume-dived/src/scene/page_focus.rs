// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a key would go inside the page of a drawing, by the accessibility tree.
//!
//! A key of the drawing in a text field writes in it or loses what is there, so the answer is
//! [`Place::Canvas`] only when all of it is known: one page in the window, with the address of the drawing and
//! no page inside it; one object with the focus, which is the block that fills that page; and no text that can
//! be edited there or around it. All that is not told, late, twice or changing is [`Place::Elsewhere`].
//!
//! This speaks of the page alone. That its window has the keyboard is for the compositor to say, and the tree
//! runs a little behind the page: what the user does in that instant is not seen here.

use std::collections::HashMap;
use std::time::Duration;

use lume_wm::WmState;

use super::{ACCESSIBLE, DOCUMENT_ROLES, ObjRef, STATE_BUSY, STATE_DEFUNCT, STATE_EDITABLE, STATE_FOCUSED, STATE_SHOWING, SceneClient, call, extents, find_frame, matches, parent, process_of, read_role, read_states};

const DOCUMENT: &str = "org.a11y.atspi.Document";
/// Later than this it says nothing about where a key would go.
const LIMIT: Duration = Duration::from_millis(400);
/// The roles there are, for a search that leaves none out.
const ROLES: std::ops::Range<u32> = 1..130;
/// A panel and a section: what a block with no role of its own is.
const BLOCKS: [u32; 2] = [39, 85];
/// The class of the block of Excalidraw that hears the keys.
const CONTAINER: &str = "excalidraw-container";
/// How much of the page that block has, in width and in height.
const FILLS: f64 = 0.9;
const DEEPEST: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Place {
    /// On the block of the drawing, with no text being written.
    Canvas,
    /// On the page of the drawing and on nothing in it.
    Nowhere,
    /// Anywhere else, or it is not known. The words name nothing that is on the screen.
    Elsewhere(&'static str),
}

/// Whether `address` is of the drawing: the site itself, and nothing that only looks like it.
pub(crate) fn is_excalidraw(address: &str) -> bool {
    reqwest::Url::parse(address).is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("excalidraw.com") && url.port().is_none() && url.username().is_empty() && url.password().is_none())
}

/// What an object says of itself.
#[derive(Clone, Default, Debug)]
struct Node {
    role: u32,
    states: u64,
    area: (i32, i32, i32, i32),
    /// Not every object has one, and not every browser tells it.
    class: Option<String>,
}

impl Node {
    fn has(&self, state: u32) -> bool {
        self.states >> state & 1 == 1
    }

    fn is_there(&self) -> bool {
        self.has(STATE_SHOWING) && !self.has(STATE_DEFUNCT)
    }

    fn fills(&self, page: &Self) -> bool {
        let part = |at: i32, size: i32, of: i32, whole: i32| {
            let shared = f64::from((at + size).min(of + whole)) - f64::from(at.max(of));
            whole > 0 && shared >= f64::from(whole) * FILLS
        };
        part(self.area.0, self.area.2, page.area.0, page.area.2) && part(self.area.1, self.area.3, page.area.1, page.area.3)
    }
}

/// The accessibility tree. `None` is always that it was not told, and never that there is none.
trait Tree {
    /// What has the focus below `root`.
    async fn focused(&self, root: &ObjRef) -> Option<Vec<ObjRef>>;
    /// The pages that show below `root`.
    async fn pages(&self, root: &ObjRef) -> Option<Vec<ObjRef>>;
    async fn address(&self, page: &ObjRef) -> Option<String>;
    async fn node(&self, obj: &ObjRef) -> Option<Node>;
    async fn parent(&self, obj: &ObjRef) -> Option<ObjRef>;
}

/// Where the focus was in one look: on the page alone when `on` is `None`.
#[derive(PartialEq, Eq)]
struct Look {
    page: ObjRef,
    on: Option<ObjRef>,
}

async fn look<T: Tree>(tree: &T, frame: &ObjRef, is_drawing: &impl Fn(&str) -> bool) -> Result<Look, &'static str> {
    let mut pages = tree.pages(frame).await.ok_or("the window does not say what pages it has")?;
    let page = pages.pop().ok_or("the window shows no page")?;
    if !pages.is_empty() {
        return Err("the window shows more than one page");
    }
    let (address, node, inner, inside, all) = tokio::join!(tree.address(&page), tree.node(&page), tree.pages(&page), tree.focused(&page), tree.focused(frame));
    if !is_drawing(&address.ok_or("the page does not say its address")?) {
        return Err("another page is in front");
    }
    let node = node.ok_or("the page does not say how it is")?;
    if !node.is_there() || node.has(STATE_BUSY) {
        return Err("the page is still loading");
    }
    // The focus in there may be told to neither of the two.
    if inner.ok_or("the page does not say what it has inside")?.iter().any(|one| *one != page) {
        return Err("there is another page inside the page");
    }
    let mut inside = inside.ok_or("the page does not say what has the focus")?;
    inside.retain(|one| *one != page);
    let all = all.ok_or("the window does not say what has the focus")?;
    if all.iter().any(|one| *one != page && !inside.contains(one)) {
        return Err("the focus is outside the page");
    }
    let on = inside.pop();
    if !inside.is_empty() {
        return Err("more than one thing says it has the focus");
    }
    if on.is_none() && !node.has(STATE_FOCUSED) {
        return Err("nothing says it has the focus");
    }
    Ok(Look { page, on })
}

/// Whether `obj` is the block of the drawing.
async fn is_canvas<T: Tree>(tree: &T, page: &ObjRef, obj: &ObjRef) -> Result<(), &'static str> {
    let (node, whole) = tokio::join!(tree.node(obj), tree.node(page));
    let node = node.ok_or("what has the focus does not say what it is")?;
    if node.has(STATE_EDITABLE) || !BLOCKS.contains(&node.role) {
        return Err("the focus is on a field or a control");
    }
    if !node.is_there() || !node.has(STATE_FOCUSED) {
        return Err("what has the focus is not on the screen");
    }
    if node.class.as_deref().is_some_and(|class| !class.split_whitespace().any(|one| one == CONTAINER)) {
        return Err("the focus is on another block of the page");
    }
    let whole = whole.ok_or("the page does not say how it is")?;
    if !node.fills(&whole) {
        return Err("the focus is on a part of the page");
    }
    // A block inside a text that is edited may not say that it is one.
    let mut at = obj.clone();
    for _ in 0..DEEPEST {
        at = tree.parent(&at).await.ok_or("what has the focus does not say where it is")?;
        if at == *page {
            return Ok(());
        }
        if tree.node(&at).await.ok_or("what is around the focus does not say what it is")?.has(STATE_EDITABLE) {
            return Err("the focus is in a text that is edited");
        }
    }
    Err("what has the focus is not in the page")
}

async fn place<T: Tree>(tree: &T, frame: &ObjRef, is_drawing: impl Fn(&str) -> bool) -> Place {
    let read = async {
        let seen = look(tree, frame, &is_drawing).await?;
        if let Some(on) = &seen.on {
            is_canvas(tree, &seen.page, on).await?;
        }
        // It took a moment, and the user may have gone on.
        if look(tree, frame, &is_drawing).await? != seen {
            return Err("the focus moved while it was read");
        }
        Ok(if seen.on.is_some() { Place::Canvas } else { Place::Nowhere })
    };
    tokio::time::timeout(LIMIT, read).await.unwrap_or(Err("the page takes too long to say what has the focus")).unwrap_or_else(Place::Elsewhere)
}

/// The tree of the session.
struct Live<'a>(&'a zbus::Connection);

impl Tree for Live<'_> {
    async fn focused(&self, root: &ObjRef) -> Option<Vec<ObjRef>> {
        matches(self.0, root, ROLES, STATE_FOCUSED).await
    }

    async fn pages(&self, root: &ObjRef) -> Option<Vec<ObjRef>> {
        matches(self.0, root, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await
    }

    async fn address(&self, page: &ObjRef) -> Option<String> {
        for name in ["URI", "DocURL"] {
            let reply = call(self.0, page, DOCUMENT, "GetAttributeValue", &name).await?;
            let address: String = reply.body().deserialize().ok()?;
            if !address.is_empty() {
                return Some(address);
            }
        }
        None
    }

    async fn node(&self, obj: &ObjRef) -> Option<Node> {
        let (role, states, area, more) = tokio::join!(read_role(self.0, obj), read_states(self.0, obj), extents(self.0, obj), call(self.0, obj, ACCESSIBLE, "GetAttributes", &()));
        let mut more: HashMap<String, String> = more?.body().deserialize().ok()?;
        Some(Node { role: role?, states: states?, area: area?, class: more.remove("class") })
    }

    async fn parent(&self, obj: &ObjRef) -> Option<ObjRef> {
        parent(self.0, obj).await
    }
}

impl SceneClient {
    /// Where a key would go in the page of the window `id`, which has to be the one in front in `wm`, a state
    /// read just now.
    pub(crate) async fn page_focus(&self, id: &str, wm: &WmState, is_drawing: impl Fn(&str) -> bool) -> Place {
        match self.connection().await {
            Ok(conn) => read_at(&conn, id, wm, is_drawing).await,
            Err(_) => Place::Elsewhere("there is no accessibility bus"),
        }
    }
}

async fn read_at(conn: &zbus::Connection, id: &str, wm: &WmState, is_drawing: impl Fn(&str) -> bool) -> Place {
    let Some(win) = wm.windows.iter().find(|w| w.id == id && w.focused) else { return Place::Elsewhere("another window is in front") };
    let frame = match tokio::time::timeout(LIMIT, find_frame(conn, win, wm)).await {
        Ok(Ok(Some(frame))) => frame,
        Ok(_) => return Place::Elsewhere("the window has no accessibility tree"),
        Err(_) => return Place::Elsewhere("the window takes too long to be found"),
    };
    // The title is all that a window alone with it is found by.
    if win.pid == 0 || process_of(conn, &frame.bus).await != Some(win.pid) {
        return Place::Elsewhere("the accessibility tree is of another program");
    }
    place(&Live(conn), &frame, is_drawing).await
}

/// For a test by hand, in a virtual machine: the accessibility bus of its session, by address.
#[cfg(test)]
pub(crate) async fn at_bus(address: &str, id: &str, wm: &WmState, is_drawing: impl Fn(&str) -> bool) -> Place {
    let conn = zbus::connection::Builder::address(address).unwrap().build().await.unwrap();
    read_at(&conn, id, wm, is_drawing).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SITE: &str = "https://excalidraw.com/";
    const ENTRY: u32 = 79;
    const ALL: (i32, i32, i32, i32) = (0, 80, 1280, 720);

    fn obj(name: &str) -> ObjRef {
        ObjRef { bus: ":1.7".into(), path: format!("/{name}") }
    }

    const fn bits(states: &[u32]) -> u64 {
        let (mut all, mut at) = (1 << STATE_SHOWING, 0);
        while at < states.len() {
            all |= 1 << states[at];
            at += 1;
        }
        all
    }

    /// A window with the drawing in it and the focus on the canvas.
    struct Fake {
        /// Name, name of what it is in, and what it says.
        nodes: Vec<(&'static str, &'static str, Node)>,
        /// The pages of the window and the one inside the page.
        pages: Vec<&'static str>,
        inner: Vec<&'static str>,
        address: Option<&'static str>,
        /// It does not answer to this.
        mute: &'static str,
        /// After this many searches for the focus it is on `then`.
        moves: Option<(usize, &'static str)>,
        searches: AtomicUsize,
        slow: Duration,
    }

    impl Fake {
        fn new() -> Self {
            let node = |role, states: &[u32]| Node { role, states: bits(states), area: ALL, class: None };
            let canvas = Node { class: Some("excalidraw excalidraw-container notranslate".into()), ..node(85, &[STATE_FOCUSED]) };
            Self {
                nodes: vec![("page", "frame", node(95, &[])), ("root", "page", node(85, &[])), ("canvas", "root", canvas)],
                pages: vec!["page"],
                inner: vec![],
                address: Some(SITE),
                mute: "",
                moves: None,
                searches: AtomicUsize::new(0),
                slow: Duration::ZERO,
            }
        }

        fn at(&mut self, name: &str) -> &mut Node {
            &mut self.nodes.iter_mut().find(|(one, ..)| *one == name).unwrap().2
        }

        /// The focus leaves the canvas for a new thing in `parent`.
        fn focus_on(mut self, parent: &'static str, role: u32, more: &[u32], area: (i32, i32, i32, i32)) -> Self {
            self.at("canvas").states = bits(&[]);
            self.nodes.push(("new", parent, Node { role, states: bits(more) | 1 << STATE_FOCUSED, area, class: None }));
            self
        }

        fn is_in(&self, name: &str, root: &str) -> bool {
            let parent = self.nodes.iter().find(|(one, ..)| *one == name).map(|(_, parent, _)| *parent);
            parent.is_some_and(|parent| parent == root || self.is_in(parent, root))
        }

        async fn reads(&self) -> Place {
            place(self, &obj("frame"), is_excalidraw).await
        }

        async fn refuses(&self, why: &str) {
            assert_eq!(self.reads().await, Place::Elsewhere(Box::leak(why.to_string().into_boxed_str())));
        }

        fn answers(&self, what: &str) -> Option<()> {
            (self.mute != what).then_some(())
        }
    }

    impl Tree for Fake {
        async fn focused(&self, root: &ObjRef) -> Option<Vec<ObjRef>> {
            self.answers(if root.path == "/frame" { "focus of the window" } else { "focus of the page" })?;
            tokio::time::sleep(self.slow).await;
            let round = self.searches.fetch_add(1, Ordering::Relaxed);
            if let Some((after, then)) = self.moves && round >= after {
                return Some(vec![obj(then)]);
            }
            let root = root.path.trim_start_matches('/');
            Some(self.nodes.iter().filter(|(name, _, node)| node.has(STATE_FOCUSED) && self.is_in(name, root)).map(|(name, ..)| obj(name)).collect())
        }

        async fn pages(&self, root: &ObjRef) -> Option<Vec<ObjRef>> {
            let (what, pages) = if root.path == "/frame" { ("pages", &self.pages) } else { ("inner pages", &self.inner) };
            self.answers(what)?;
            Some(pages.iter().map(|name| obj(name)).collect())
        }

        async fn address(&self, _: &ObjRef) -> Option<String> {
            self.address.map(Into::into)
        }

        async fn node(&self, wanted: &ObjRef) -> Option<Node> {
            self.answers(&wanted.path)?;
            self.nodes.iter().find(|(name, ..)| obj(name) == *wanted).map(|(.., node)| node.clone())
        }

        async fn parent(&self, of: &ObjRef) -> Option<ObjRef> {
            self.answers("parent")?;
            self.nodes.iter().find(|(name, ..)| obj(name) == *of).map(|(_, parent, _)| obj(parent))
        }
    }

    #[tokio::test]
    async fn the_canvas_is_known_with_and_without_its_class() {
        let mut fake = Fake::new();
        assert_eq!(fake.reads().await, Place::Canvas);
        fake.at("canvas").class = None;
        assert_eq!(fake.reads().await, Place::Canvas);
    }

    #[tokio::test]
    async fn the_page_alone_is_nowhere() {
        let mut fake = Fake::new();
        fake.at("canvas").states = bits(&[]);
        fake.refuses("nothing says it has the focus").await;
        fake.at("page").states = bits(&[STATE_FOCUSED]);
        assert_eq!(fake.reads().await, Place::Nowhere);
    }

    #[tokio::test]
    async fn no_field_and_no_control_is_the_canvas() {
        // as big as the page, so that only what it is tells them apart
        for role in [ENTRY, super::super::ROLE_PASSWORD, 61, 43, 11, 16, 28, 0] {
            Fake::new().focus_on("root", role, &[], ALL).refuses("the focus is on a field or a control").await;
        }
        for role in BLOCKS {
            Fake::new().focus_on("root", role, &[STATE_EDITABLE], ALL).refuses("the focus is on a field or a control").await;
        }
    }

    #[tokio::test]
    async fn a_block_in_a_text_that_is_edited_is_not_the_canvas() {
        let mut fake = Fake::new();
        fake.at("root").states = bits(&[STATE_EDITABLE]);
        fake.refuses("the focus is in a text that is edited").await;
    }

    #[tokio::test]
    async fn another_block_is_not_the_canvas() {
        Fake::new().focus_on("root", 85, &[], (0, 80, 1280, 300)).refuses("the focus is on a part of the page").await;
        Fake::new().focus_on("root", 85, &[], (0, 80, 300, 720)).refuses("the focus is on a part of the page").await;
        let mut fake = Fake::new();
        fake.at("canvas").class = Some("my-excalidraw-container-not".into());
        fake.refuses("the focus is on another block of the page").await;
        // nobody knows how big a page of no size is
        let mut fake = Fake::new();
        (fake.at("page").area, fake.at("canvas").area) = ((0, 0, 0, 0), (0, 0, 0, 0));
        fake.refuses("the focus is on a part of the page").await;
    }

    #[tokio::test]
    async fn the_focus_outside_the_page_or_in_two_places_is_a_no() {
        Fake::new().focus_on("frame", ENTRY, &[], ALL).refuses("the focus is outside the page").await;
        let mut fake = Fake::new().focus_on("root", ENTRY, &[], ALL);
        fake.at("canvas").states = bits(&[STATE_FOCUSED]);
        fake.refuses("more than one thing says it has the focus").await;
    }

    #[tokio::test]
    async fn another_page_or_one_more_is_a_no() {
        let mut fake = Fake::new();
        fake.address = Some("https://example.com/");
        fake.refuses("another page is in front").await;
        fake.address = None;
        fake.refuses("the page does not say its address").await;
        let mut fake = Fake::new();
        fake.pages = vec!["page", "other"];
        fake.refuses("the window shows more than one page").await;
        fake.pages = vec![];
        fake.refuses("the window shows no page").await;
        let mut fake = Fake::new();
        fake.inner = vec!["embedded"];
        fake.refuses("there is another page inside the page").await;
        let mut fake = Fake::new();
        fake.at("page").states |= 1 << STATE_BUSY;
        fake.refuses("the page is still loading").await;
    }

    #[tokio::test]
    async fn whatever_is_not_told_is_a_no() {
        for what in ["pages", "inner pages", "focus of the window", "focus of the page", "/page", "/canvas", "/root", "parent"] {
            let mut fake = Fake::new();
            fake.mute = what;
            let place = fake.reads().await;
            assert!(matches!(place, Place::Elsewhere(_)), "{what}: {place:?}");
        }
    }

    #[tokio::test]
    async fn what_moves_while_it_is_read_is_a_no() {
        let mut fake = Fake::new();
        fake.nodes.push(("field", "root", Node { role: ENTRY, states: bits(&[]), area: ALL, class: None }));
        // the first look asks twice, the page and the window
        fake.moves = Some((2, "field"));
        fake.refuses("the focus moved while it was read").await;
    }

    #[tokio::test]
    async fn an_answer_that_comes_late_is_a_no() {
        let mut fake = Fake::new();
        fake.slow = LIMIT;
        fake.refuses("the page takes too long to say what has the focus").await;
    }

    #[test]
    fn only_the_site_itself_is_the_drawing() {
        for yes in [SITE, "https://excalidraw.com/#room=abc,def", "https://excalidraw.com:443/"] {
            assert!(is_excalidraw(yes), "{yes}");
        }
        for no in ["", "about:blank", "http://excalidraw.com/", "https://excalidraw.com.example.org/", "https://example.org/?excalidraw.com", "https://excalidraw.com@example.org/", "https://a@excalidraw.com/", "https://libraries.excalidraw.com/", "https://excalidraw.com:8443/"] {
            assert!(!is_excalidraw(no), "{no}");
        }
    }
}
