// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a point or the keyboard is on a drawing: something that shows a picture and tells nothing of what is in it, as the screen of
//! another computer in a page does. A click there may do anything, and so may a letter.
//!
//! A canvas, an embedded program and a framed page that nothing is told of are drawings always. An image and a video are drawings when they
//! stand alone in a page: inside of a link or a button with a name they are that one. A page may also lay a field over the drawing, to get
//! the keys for it, and that field looks like any other: where it stands, and how small it is, tells.
//!
//! What it cannot see: a drawing that is the background of a plain part of the page, and one that says it is something else.

use std::collections::HashSet;
use std::time::Instant;

use futures_util::future::join_all;
use lume_wm::{WmState, WmWindow};

use super::{AROUND_TIMEOUT, DOCUMENT_ROLES, Element, ObjRef, ROLE_FRAME, ROLE_ICON, ROLE_IMAGE, STATE_EDITABLE, STATE_FOCUSED, STATE_SHOWING, Scene, SceneClient, WindowMapping};
use super::{address, children, extents, find_frame, matches, matches_all, object_at, output_scale, parent, property, read_role, read_states};
use crate::actions::is_browser;
use crate::quadro;

/// Canvas, drawing area and embedded.
const BLANK: &[u32] = &[6, 18, 78];
/// Embedded: what a page calls an application. An editor of text calls itself that as well.
const APPLICATION: u32 = 78;
/// Section.
const PLAIN: u32 = 85;
/// A page puts so far to the left what nobody is meant to see.
const OUT_OF_SIGHT: i32 = -4000;
/// Internal frame: what a page puts another page in.
const FRAMED: u32 = 28;
/// Icon, image, chart, image map and video.
const PICTURES: &[u32] = &[ROLE_ICON, ROLE_IMAGE, 80, 100, 107];
/// Check box, menu items, tab, buttons, link and switch: what is pressed, and has a name of its own.
const PRESSED: &[u32] = &[7, 8, 35, 37, 43, 44, 45, 62, 88, 129, 130];
/// A smaller one shows no screen that anybody works on: a graph beside a number, the map of a text.
const LEAST: (i32, i32) = (200, 150);
/// A field that is this thin is not for the eyes.
const THIN: i32 = 4;
/// More pages than these, one in the other, nobody reads.
const DEEP: usize = 6;

/// What is under a point, or has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    /// The app tells what it is, and it is no drawing.
    Told,
    Drawing(Site),
    Untold,
}

/// Whose page a drawing is in, by the address and never by a title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// The drawing site itself, in no other page and with no other page in between.
    Board,
    /// The sheet of paper of a document and the one of a table: drawings that the Dive cannot write on yet.
    Docs,
    Sheets,
    Other,
}

impl Site {
    /// `pages`: the addresses from the one that has the drawing to the outer one.
    fn of(pages: &[String]) -> Self {
        if let [page] = pages && quadro::is_its_address(page) {
            return Self::Board;
        }
        // These take their keys in a page of their own inside of the page.
        let Some(outer) = pages.last().and_then(|page| reqwest::Url::parse(page).ok()) else { return Self::Other };
        match outer.path().split('/').nth(1) {
            _ if outer.scheme() != "https" || outer.host_str() != Some("docs.google.com") => Self::Other,
            Some("document") => Self::Docs,
            Some("spreadsheets") => Self::Sheets,
            _ => Self::Other,
        }
    }
}

/// One part of a page on the way from a point up to its page, the innermost first.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Part {
    role: u32,
    /// It says what it is called.
    named: bool,
}

/// Whether these are of a drawing. `in_page`: the pictures of other apps are theirs, as the icons of a folder.
fn is_drawn(parts: &[Part], in_page: bool) -> bool {
    let is_blank = |part: &Part| BLANK.contains(&part.role) || part.role == FRAMED;
    let is_of_a_control = || parts.iter().any(|part| part.named && PRESSED.contains(&part.role));
    parts.iter().any(is_blank) || in_page && parts.iter().any(|part| PICTURES.contains(&part.role)) && !is_of_a_control()
}

type Box4 = (i32, i32, i32, i32);

/// A drawing in a window, and where it is.
#[derive(Debug, Clone, PartialEq)]
struct Drawing {
    at: Box4,
    /// An image or a video.
    is_picture: bool,
    /// The page that it is in. `None`: the window.
    page: Option<ObjRef>,
}

impl Drawing {
    fn is_big(&self) -> bool {
        self.at.2 >= LEAST.0 && self.at.3 >= LEAST.1
    }

    /// Whether most of `window` is it: a page has images everywhere, and a screen is the page.
    fn fills(&self, window: Box4) -> bool {
        let size = |(_, _, w, h): Box4| i64::from(w) * i64::from(h);
        size(self.at) * 5 >= size(window) * 2
    }
}

fn holds((x, y, w, h): Box4, (px, py): (i32, i32)) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

fn middle((x, y, w, h): Box4) -> (i32, i32) {
    (x + w / 2, y + h / 2)
}

/// What has the keyboard, as far as that tells where its keys go.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Keyboard {
    at: Box4,
    is_field: bool,
    named: bool,
    /// It says that it is there to search: what a page lays over a map, and not over a screen.
    searches: bool,
}

/// Which of `drawings` gets the keys. `keyboard`: `None` when nothing that is listed has it.
fn under_the_keys<'a>(keyboard: Option<Keyboard>, drawings: &'a [Drawing], window: Box4) -> Option<&'a Drawing> {
    let shows = |drawing: &&Drawing| drawing.is_big() && (!drawing.is_picture || drawing.fills(window));
    let Some(keyboard) = keyboard else { return drawings.iter().find(shows) };
    let is_hidden = keyboard.at.2 <= THIN || keyboard.at.3 <= THIN || !holds(window, middle(keyboard.at));
    if keyboard.is_field && is_hidden {
        return drawings.iter().find(shows);
    }
    if keyboard.is_field && keyboard.searches {
        return None;
    }
    drawings.iter().filter(|drawing| drawing.is_big()).find(|drawing| {
        let over = holds(drawing.at, middle(keyboard.at)) && (!drawing.is_picture || !keyboard.named);
        // What can be pressed may be all that is told of the drawing inside of it.
        keyboard.is_field && over || !keyboard.is_field && !drawing.is_picture && holds(keyboard.at, middle(drawing.at))
    })
}

/// The way from a thing up to its page, and all the pages from there on, the innermost first.
struct Way {
    parts: Vec<Part>,
    pages: Vec<ObjRef>,
}

/// The fields of `place`, an application of a page, when it is an editor: it tells of a field that can be seen and of a button with a name, and of
/// nothing that may be a screen. A remote screen hides its field, or has a canvas, a picture or a page that is not told.
async fn fields_of_editor(conn: &zbus::Connection, place: &ObjRef) -> Option<Vec<ObjRef>> {
    let fields = matches_all(conn, place, [-1; 5], 1 << STATE_EDITABLE | 1 << STATE_SHOWING);
    let screens = matches(conn, place, BLANK.iter().copied().chain([FRAMED]), STATE_SHOWING);
    let pictures = matches(conn, place, PICTURES.iter().copied(), STATE_SHOWING);
    let pressed = matches(conn, place, PRESSED.iter().copied(), STATE_SHOWING);
    let (area, fields, screens, pictures, pressed) = tokio::join!(extents(conn, place), fields, screens, pictures, pressed);
    let (area, fields, pressed) = (area?, fields?, pressed?);
    if screens?.iter().any(|screen| screen != place) {
        return None;
    }
    let (at, shown, names) = tokio::join!(
        join_all(fields.iter().map(|field| extents(conn, field))),
        join_all(pictures?.iter().map(|picture| extents(conn, picture)).collect::<Vec<_>>()),
        join_all(pressed.iter().map(|button| property(conn, button, "Name"))),
    );
    let is_seen = |at: &Box4| at.2 > THIN && at.3 > THIN && holds(area, middle(*at));
    let may_be_a_screen = shown.into_iter().any(|at| at.is_none_or(|(_, _, w, h)| w >= LEAST.0 && h >= LEAST.1));
    let is_named = names.into_iter().flatten().any(|name| name.chars().any(char::is_alphanumeric));
    (!may_be_a_screen && is_named && at.iter().flatten().any(is_seen)).then_some(fields)
}

async fn way_up(conn: &zbus::Connection, from: &ObjRef) -> Option<Way> {
    const MOST: usize = 128;
    let (mut at, mut way) = (from.clone(), Way { parts: Vec::new(), pages: Vec::new() });
    let mut below: Vec<ObjRef> = Vec::new();
    for _ in 0..MOST {
        let mut role = read_role(conn, &at).await?;
        // In the field of an editor, or on one of its buttons. What else is in it tells nothing.
        if role == APPLICATION
            && way.pages.is_empty()
            && let Some(fields) = fields_of_editor(conn, &at).await
            && (way.parts.iter().any(|part| part.named) || below.iter().any(|part| fields.contains(part)))
        {
            role = PLAIN;
        }
        if role == ROLE_FRAME {
            return Some(way);
        }
        if DOCUMENT_ROLES.contains(&role) {
            way.pages.push(at.clone());
        } else if way.pages.is_empty() {
            let named = PRESSED.contains(&role) && property(conn, &at, "Name").await.is_some_and(|name| name.chars().any(char::is_alphanumeric));
            way.parts.push(Part { role, named });
        }
        below.push(at.clone());
        at = parent(conn, &at).await.filter(|up| *up != at && !up.path.ends_with("/null") && !up.path.ends_with("/root"))?;
    }
    None
}

/// Whose `pages` these are, the innermost first. One that does not say its address is no known one.
async fn site_of(conn: &zbus::Connection, app_id: &str, pages: &[ObjRef]) -> Site {
    if !is_browser(app_id) {
        return Site::Other;
    }
    let told = join_all(pages.iter().map(|page| address(conn, page))).await;
    Site::of(&told.into_iter().map(Option::unwrap_or_default).collect::<Vec<_>>())
}

/// [`drawings_in`] for an app that does not search by itself: part by part. One that does not say what it is may be a drawing.
async fn walk(conn: &zbus::Connection, frame: &ObjRef) -> Option<(Vec<Drawing>, Box4)> {
    const MOST: usize = 2000;
    let mut level: Vec<(ObjRef, Option<ObjRef>)> = children(conn, frame).await.into_iter().map(|obj| (obj, None)).collect();
    let (mut out, mut area, mut read) = (Vec::new(), None, 0);
    while !level.is_empty() {
        read += level.len();
        if read > MOST {
            return None;
        }
        let look = level.iter().map(|(obj, _)| async move { tokio::join!(read_role(conn, obj), read_states(conn, obj), children(conn, obj)) });
        let mut below = Vec::new();
        for ((obj, page), (role, states, parts)) in level.iter().zip(join_all(look).await) {
            let role = role?;
            if states.is_some_and(|states| states >> STATE_SHOWING & 1 == 0) {
                continue;
            }
            let is_picture = page.is_some() && PICTURES.contains(&role);
            if is_picture || BLANK.contains(&role) || role == FRAMED && parts.is_empty() {
                out.push(Drawing { at: extents(conn, obj).await?, is_picture, page: page.clone() });
            }
            let is_page = DOCUMENT_ROLES.contains(&role);
            if is_page && area.is_none() {
                area = extents(conn, obj).await;
            }
            below.extend(parts.into_iter().map(|part| (part, if is_page { Some(obj.clone()) } else { page.clone() })));
        }
        level = below;
    }
    let area = match area {
        Some(area) => area,
        None => extents(conn, frame).await?,
    };
    Some((out, area))
}

/// All drawings of the window, the small ones too, and the place that a page has there, in the unit of the page, or the window without one.
/// `None` when a part of it does not tell.
async fn drawings_in(conn: &zbus::Connection, frame: &ObjRef) -> Option<(Vec<Drawing>, Box4)> {
    match search(conn, frame).await {
        Some(found) => Some(found),
        None => walk(conn, frame).await,
    }
}

async fn search(conn: &zbus::Connection, frame: &ObjRef) -> Option<(Vec<Drawing>, Box4)> {
    let mut places: Vec<(ObjRef, bool)> = vec![(frame.clone(), false)];
    let (mut seen, mut out, mut area) = (HashSet::from([frame.clone()]), Vec::new(), None);
    for _ in 0..DEEP {
        let look = places.iter().map(|(place, is_page)| async move {
            // The pictures of an app that is no page are its own.
            let pictures = async { if *is_page { matches(conn, place, PICTURES.iter().copied(), STATE_SHOWING).await } else { Some(Vec::new()) } };
            let blank = matches(conn, place, BLANK.iter().copied().chain([FRAMED]), STATE_SHOWING);
            tokio::join!(blank, pictures, matches(conn, place, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING))
        });
        let found = join_all(look).await;
        let mut below = Vec::new();
        for ((place, is_page), (blank, pictures, pages)) in places.iter().zip(found) {
            let page = is_page.then(|| place.clone());
            let all = blank?.into_iter().map(|obj| (obj, false)).chain(pictures?.into_iter().map(|obj| (obj, true)));
            let sizes = join_all(all.map(|(obj, is_picture)| async move {
                let at = extents(conn, &obj).await?;
                // The page inside of it is asked by itself.
                let role = if is_picture { None } else { Some(read_role(conn, &obj).await?) };
                let is_told = match role {
                    Some(FRAMED) => !children(conn, &obj).await.is_empty(),
                    // An editor keeps its menus in one as well, out of sight, and that one is said to be as large as the way to there.
                    Some(APPLICATION) => at.0 < OUT_OF_SIGHT || fields_of_editor(conn, &obj).await.is_some(),
                    _ => false,
                };
                Some((at, is_picture, is_told))
            }))
            .await;
            for size in sizes {
                // One that is gone by now shows nothing.
                let Some((at, is_picture, false)) = size else { continue };
                out.push(Drawing { at, is_picture, page: page.clone() });
            }
            below.extend(pages?.into_iter().filter(|page| seen.insert(page.clone())).map(|page| (page, true)));
        }
        if area.is_none() {
            let shown = join_all(below.iter().map(|(page, _)| extents(conn, page))).await.into_iter().flatten();
            area = shown.max_by_key(|(_, _, w, h)| i64::from(*w) * i64::from(*h)).or(extents(conn, frame).await);
        }
        if below.is_empty() {
            return Some((out, area?));
        }
        places = below;
    }
    None
}

/// What `look` finds, for the keyboard or for the pointer. What it takes is told, and whether nobody answered.
async fn told_within(keys: bool, look: impl Future<Output = Option<Spot>>) -> Spot {
    let began = Instant::now();
    let spot = tokio::time::timeout(AROUND_TIMEOUT, Box::pin(look)).await.ok().flatten().unwrap_or(Spot::Untold);
    crate::trace::emit("drawing.asked", serde_json::json!({ "keys": keys, "us": began.elapsed().as_micros() as u64, "untold": spot == Spot::Untold, "drawing": matches!(spot, Spot::Drawing(_)) }));
    spot
}

impl SceneClient {
    /// What is at `point`, a global one. `element` is what the list has there.
    pub(crate) async fn spot(&self, scene: &Scene, wm: &WmState, point: (f64, f64), element: Option<&Element>) -> Spot {
        #[cfg(test)]
        if !self.has_app().await {
            return super::tests::SPOT.get();
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let win = wm.windows.iter().find(|w| w.id == scene.window_id)?;
            let frame = scene.frame.as_ref()?;
            let mapping = WindowMapping::derive(win, extents(&conn, frame).await?)?;
            let (x, y) = mapping.to_surface(point, self.hit_scale(&conn, scene, output_scale(wm, win)).await);
            let mut way = way_up(&conn, &object_at(&conn, frame, x, y).await?).await?;
            // The window of some apps answers with the empty view that its page is in, and only the page itself tells more.
            if way.pages.is_empty() && let Some(element) = element.filter(|e| e.page.is_some()) {
                let page = way_up(&conn, &element.obj).await?.pages.into_iter().next()?;
                way = way_up(&conn, &object_at(&conn, &page, x, y).await?).await?;
            }
            if is_drawn(&way.parts, !way.pages.is_empty() && element.is_none_or(|e| !e.is_editable())) {
                return Some(Spot::Drawing(site_of(&conn, &scene.app_id, &way.pages).await));
            }
            let is_named = way.parts.iter().any(|part| part.named);
            if is_named || element.is_some_and(|e| !e.is_editable()) || way.pages.is_empty() && element.is_some() {
                return Some(Spot::Told);
            }
            // A field, or a part that says nothing of itself: a drawing may be right behind it.
            if let Some(field) = element {
                return Some(self.keys_of(&conn, &scene.app_id, frame, field).await.unwrap_or(Spot::Untold));
            }
            let at = mapping.to_surface(point, scene.elements.iter().find_map(|e| e.page).unwrap_or(1.0));
            match drawings_in(&conn, frame).await?.0.into_iter().find(|drawing| !drawing.is_picture && holds(drawing.at, at)) {
                // What lies over it has to be of the same page.
                Some(drawing) if drawing.page.as_ref() == way.pages.first() => Some(Spot::Drawing(site_of(&conn, &scene.app_id, &way.pages).await)),
                Some(_) => Some(Spot::Drawing(Site::Other)),
                None if way.parts.is_empty() => None,
                None => Some(Spot::Told),
            }
        };
        told_within(false, look).await
    }

    /// Where the keys go that are for `element`, which has the keyboard.
    async fn keys_of(&self, conn: &zbus::Connection, app_id: &str, frame: &ObjRef, element: &Element) -> Option<Spot> {
        let (at, drawings, way) = tokio::join!(extents(conn, &element.obj), drawings_in(conn, frame), way_up(conn, &element.obj));
        let (at, (drawings, area), way) = (at?, drawings?, way?);
        let target = crate::actions::as_target(element, true);
        let keyboard = Keyboard { at, is_field: element.is_editable(), named: element.name.chars().any(char::is_alphanumeric), searches: crate::risk::is_search(&target) };
        Some(match under_the_keys(Some(keyboard), &drawings, area) {
            // The board is one page. The field of a document is in a page of its own, over the drawing of the outer one.
            Some(drawing) => Spot::Drawing(match site_of(conn, app_id, &way.pages).await {
                Site::Board if drawing.page.as_ref() != way.pages.first() => Site::Other,
                site => site,
            }),
            None => Spot::Told,
        })
    }

    /// Where a key goes in `win`, the window in front. `element` is what is known to have the keyboard there; the bars of a browser are not
    /// for this to judge, and neither are the fields of an app that is no page.
    pub(crate) async fn under_the_keyboard(&self, scene: Option<&Scene>, win: &WmWindow, wm: &WmState, element: Option<&Element>) -> Spot {
        #[cfg(test)]
        if !self.has_app().await {
            return super::tests::SPOT.get();
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let frame = match scene.and_then(|scene| scene.frame.clone()) {
                Some(frame) => frame,
                None => find_frame(&conn, win, wm).await.ok()??,
            };
            if let Some(element) = element {
                return self.keys_of(&conn, &win.app_id, &frame, element).await;
            }
            let (drawings, area) = drawings_in(&conn, &frame).await?;
            // It may say itself that it has the keyboard, whatever its size.
            let mut pages: Vec<ObjRef> = Vec::new();
            for drawing in &drawings {
                pages.extend(drawing.page.clone().filter(|page| !pages.contains(page)));
            }
            let places = pages.iter().chain([&frame]).map(|place| matches_all(&conn, place, [-1; 5], 1 << STATE_FOCUSED));
            for has in join_all(places).await.into_iter().flatten().flatten().filter(|obj| *obj != frame) {
                if let Some(way) = way_up(&conn, &has).await
                    && way.parts.first().is_some_and(|part| is_drawn(&[*part], !way.pages.is_empty()))
                {
                    return Some(Spot::Drawing(site_of(&conn, &win.app_id, &way.pages).await));
                }
            }
            if under_the_keys(None, &drawings, area).is_none() {
                return Some(Spot::Told);
            }
            // Every one of them has to be on the board: which one gets the key nobody tells.
            let [page] = &pages[..] else { return Some(Spot::Drawing(Site::Other)) };
            let way = way_up(&conn, page).await?;
            Some(Spot::Drawing(if drawings.iter().all(|drawing| drawing.page.is_some()) { site_of(&conn, &win.app_id, &way.pages).await } else { Site::Other }))
        };
        told_within(true, look).await
    }

    /// Whether the outer page of `win` is the drawing site.
    pub(crate) async fn is_on_the_board(&self, win: &WmWindow, wm: &WmState) -> bool {
        #[cfg(test)]
        if !self.has_app().await && super::tests::PAGE.with_borrow(Option::is_none) {
            return super::tests::ON_THE_BOARD.get();
        }
        is_browser(&win.app_id) && self.page_in(win, wm).await.is_some_and(|page| quadro::is_its_address(&page.address))
    }
}

#[cfg(test)]
mod tests;
