//! macOS Tahoe stacked notification deck widget and analytical spring physics.
//!
//! Instead of slicing cards inside growing `.clip(true)` containers (which
//! guillotines cards and pops shadows in on the final frame), `NotificationDeck`
//! lays out the header and every card at its true natural height and animates
//! them in strict back-to-front painter's order with exact damped harmonic
//! oscillator springs:
//! - Older cards physically slide out from underneath the lead card, scaling
//!   from inset stacked blades (`0.942` / `0.884` / `0.84`) up to `1.0` around
//!   the visual card's bottom-center while lifting smoothly out of recessed
//!   ambient-occlusion shadow.
//! - The group header (`App   ^ Show less  ×`) emerges softly from behind
//!   the lead card's top edge on expand and tucks cleanly behind it on collapse.
//! - Mid-flight clicks preserve each spring's exact position and velocity for
//!   zero-stutter interruption.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, Widget, mouse, overlay, renderer};
use cosmic::iced::{Background, Border, Color, Event, Length, Point, Rectangle, Size, Transformation, Vector};

use super::pill::{self, CLOSE_OVERHANG, PEEK_H, PEEK_H2};
use crate::surfaces::kit;

/// Exact analytical damped harmonic oscillator (`0.0` = collapsed, `1.0` = expanded).
///
/// Unconditionally stable for any frame delta `dt` (30–240 Hz or frame hitch)
/// and preserves continuous momentum across mid-flight target reversals.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
    /// Natural angular frequency `ω` (rad/s).
    omega: f32,
    /// Damping ratio `ζ` (`< 1.0` subtle velvet cushion, `>= 1.0` critically damped).
    zeta: f32,
    active: bool,
}

impl Spring {
    pub const fn still(v: f32) -> Self {
        Self { pos: v, vel: 0.0, target: v, omega: 16.0, zeta: 1.0, active: false }
    }

    pub fn set_target(&mut self, target: f32, omega: f32, zeta: f32) {
        self.target = target;
        self.omega = omega.max(1.0);
        self.zeta = zeta.max(0.5);
        self.active = (self.pos - self.target).abs() > 0.0006 || self.vel.abs() > 0.004;
    }

    pub fn snap(&mut self, value: f32) {
        self.pos = value;
        self.vel = 0.0;
        self.target = value;
        self.active = false;
    }

    pub fn running(&self) -> bool {
        self.active
    }

    /// Advances the spring analytically by `dt` seconds. Returns `true` if still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if !self.active {
            return false;
        }
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return true;
        }
        let x0 = self.pos - self.target;
        let v0 = self.vel;
        let w = self.omega;
        let z = self.zeta;

        let (x, v) = if z < 0.9999 {
            let wd = w * (1.0 - z * z).sqrt();
            let decay = (-z * w * dt).exp();
            let a = x0;
            let b = (v0 + z * w * x0) / wd;
            let (sin_t, cos_t) = (wd * dt).sin_cos();
            let x = decay * (a * cos_t + b * sin_t);
            let v = decay * ((b * wd - a * z * w) * cos_t - (a * wd + b * z * w) * sin_t);
            (x, v)
        } else {
            let decay = (-w * dt).exp();
            let c = v0 + w * x0;
            let x = decay * (x0 + c * dt);
            let v = decay * (v0 - w * c * dt);
            (x, v)
        };

        self.pos = self.target + x;
        self.vel = v;

        if x.abs() < 0.0006 && v.abs() < 0.004 {
            self.pos = self.target;
            self.vel = 0.0;
            self.active = false;
        }
        self.active
    }
}

/// Multi-channel spring state for one notification group stack.
///
/// Each card has its own spring with graduated angular frequency so cards fan
/// out in a lush, organic cascade on expand and sweep cleanly back together on
/// collapse while preserving full momentum on mid-flight reversals.
#[derive(Debug, Clone)]
pub struct GroupSpring {
    pub header: Spring,
    pub lead: Spring,
    /// One spring per older card (`members[1..]`).
    pub cards: Vec<Spring>,
    /// Subtle hover breath (`0.0..1.0`) on the collapsed stack.
    pub hover_lift: Spring,
}

impl GroupSpring {
    pub fn still(expanded: bool, older_count: usize) -> Self {
        let v = if expanded { 1.0 } else { 0.0 };
        Self {
            header: Spring::still(v),
            lead: Spring::still(v),
            cards: vec![Spring::still(v); older_count],
            hover_lift: Spring::still(0.0),
        }
    }

    pub fn sync_count(&mut self, older_count: usize, expanded: bool) {
        if self.cards.len() < older_count {
            let seed = self.cards.last().copied().unwrap_or(self.lead);
            while self.cards.len() < older_count {
                let mut s = Spring::still(seed.pos);
                s.vel = seed.vel;
                if self.running() {
                    let idx = self.cards.len();
                    let (w, z) = card_spring_params(idx, expanded);
                    s.set_target(if expanded { 1.0 } else { 0.0 }, w, z);
                }
                self.cards.push(s);
            }
        } else if self.cards.len() > older_count {
            self.cards.truncate(older_count);
        }
    }

    /// Starts an expand (`true`) or collapse (`false`) transition from the live pose.
    pub fn set_expanded(&mut self, expanded: bool, older_count: usize, animate: bool) {
        self.sync_count(older_count, expanded);
        let target = if expanded { 1.0 } else { 0.0 };
        if !animate {
            self.header.snap(target);
            self.lead.snap(target);
            for s in &mut self.cards {
                s.snap(target);
            }
            self.hover_lift.snap(0.0);
            return;
        }
        if expanded {
            self.header.set_target(1.0, 17.8, 0.92);
            self.lead.set_target(1.0, 16.8, 0.89);
            self.hover_lift.set_target(0.0, 24.0, 1.0);
        } else {
            // Collapse: header clears swiftly ahead of the rising lead card;
            // critically damped so cards tuck home crisply with zero bounce.
            self.header.set_target(0.0, 24.0, 1.0);
            self.lead.set_target(0.0, 19.6, 0.98);
        }
        for (idx, s) in self.cards.iter_mut().enumerate() {
            let (w, z) = card_spring_params(idx, expanded);
            s.set_target(target, w, z);
        }
        // Advance a tiny seed step so the click frame itself shows immediate life.
        self.step(0.004);
    }

    pub fn set_hover_lift(&mut self, lifted: bool, animate: bool) {
        let target = if lifted { 1.0 } else { 0.0 };
        if !animate {
            self.hover_lift.snap(target);
        } else if (self.hover_lift.target - target).abs() > 0.01 {
            self.hover_lift.set_target(target, 22.0, 0.96);
        }
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let mut any = false;
        any |= self.header.step(dt);
        any |= self.lead.step(dt);
        for s in &mut self.cards {
            any |= s.step(dt);
        }
        any |= self.hover_lift.step(dt);
        any
    }

    pub fn running(&self) -> bool {
        self.header.running()
            || self.lead.running()
            || self.hover_lift.running()
            || self.cards.iter().any(Spring::running)
    }

    pub fn is_settled_collapsed(&self) -> bool {
        !self.running()
            && self.header.pos <= 0.001
            && self.lead.pos <= 0.001
            && self.cards.iter().all(|s| s.pos <= 0.001)
    }

    /// Whether older card `idx` (from 0) is far enough out of the pile to show
    /// what is on it: closer, only the foot under its buttons is seen, and
    /// the frame of the click would prepare every card's words for nothing.
    /// The hover's breath moves no card out of its place.
    pub fn shows_content(&self, idx: usize) -> bool {
        self.cards.get(idx).map_or(self.lead.pos, |s| s.pos) > CONTENT_FROM
    }

    pub fn is_settled_expanded(&self) -> bool {
        !self.running()
            && self.header.pos >= 0.999
            && self.lead.pos >= 0.999
            && self.cards.iter().all(|s| s.pos >= 0.999)
    }
}

/// How far out a card's foot shows no more than the room under its buttons.
const CONTENT_FROM: f32 = 0.015;

/// The size older card `i` is drawn at, `p` of its way out of the pile.
fn card_scale(card_idx: usize, p: f32) -> f32 {
    let closed = match card_idx {
        1 => 0.942,
        2 => 0.884,
        _ => 0.840,
    };
    closed + (1.0 - closed) * ease_out_quad(p.clamp(0.0, 1.0))
}

/// How much narrower than a card `w` wide it is then, on each side.
fn card_side(card_idx: usize, p: f32, w: f32) -> f32 {
    w * (1.0 - card_scale(card_idx, p)) * 0.5
}

/// Where the columns of [`NotificationDeck::drawn_columns`] begin, in radii
/// of a card: by the last, a corner leaves open no more than a foot shows.
const CORNER_STEPS: [f32; 4] = [0.0, 0.1, 0.25, 0.5];

/// `area` cut in the columns `(x, top)`, mirrored about the middle of a card
/// from `left`, `w` wide. The outer ones hold what is beside the card.
fn column_clips(columns: &[(f32, f32)], area: Rectangle, left: f32, w: f32) -> Vec<Rectangle> {
    let (end, bottom) = (area.x + area.width, area.y + area.height);
    let mut clips = Vec::with_capacity(columns.len() * 2);
    let mut clip = |from: f32, to: f32, top: f32| {
        let (from, to, top) = (from.max(area.x), to.min(end), top.max(area.y));
        if to > from && bottom > top {
            clips.push(Rectangle { x: from, y: top, width: to - from, height: bottom - top });
        }
    };
    for (k, &(x, top)) in columns.iter().enumerate() {
        let from = if k == 0 { f32::NEG_INFINITY } else { left + x };
        let mirrored = if k == 0 { f32::INFINITY } else { left + w - x };
        match columns.get(k + 1) {
            Some(&(next, _)) => {
                clip(from, left + next, top);
                clip(left + w - next, mirrored, top);
            }
            None => clip(from, mirrored, top),
        }
    }
    clips
}

fn card_spring_params(older_idx: usize, expanded: bool) -> (f32, f32) {
    let c = older_idx.min(5) as f32;
    if expanded {
        // Gentle graduated fan cascade (~18 ms perceived wave between cards)
        // with a barely-perceptible velvet cushion (ζ = 0.87 -> ~0.35% settle).
        (16.2 - 1.15 * c, 0.87)
    } else {
        // Crisp, cohesive tuck-in: every card lifts immediately on click with
        // critically damped settling (zero overshoot past the stacked deck).
        (19.2 - 0.35 * c, 0.98)
    }
}

/// Custom Iced widget rendering a stacked / fanning notification group.
pub struct NotificationDeck<'a, M> {
    /// `[header, card_0, card_1, ..., card_{n-1}]`
    children: Vec<Element<'a, M>>,
    expanded: bool,
    p_header: f32,
    p_lead: f32,
    p_cards: Vec<f32>,
    hover_lift: f32,
    row_spacing: f32,
    dark: bool,
    /// The new look's shade over a card behind another.
    shade: Color,
    card_alpha: f32,
    on_expand: Option<M>,
}

impl<'a, M> NotificationDeck<'a, M> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        header: Element<'a, M>,
        cards: Vec<Element<'a, M>>,
        expanded: bool,
        spring: &GroupSpring,
        row_spacing: f32,
        dark: bool,
        shade: Color,
        card_alpha: f32,
        on_expand: Option<M>,
    ) -> Self {
        let older_count = cards.len().saturating_sub(1);
        let mut children = Vec::with_capacity(cards.len() + 1);
        children.push(header);
        children.extend(cards);
        let mut p_cards = Vec::with_capacity(older_count);
        for idx in 0..older_count {
            let p = spring.cards.get(idx).map_or(spring.lead.pos, |s| s.pos);
            p_cards.push(p);
        }
        Self {
            children,
            expanded,
            p_header: spring.header.pos,
            p_lead: spring.lead.pos,
            p_cards,
            hover_lift: spring.hover_lift.pos,
            row_spacing,
            dark,
            shade,
            card_alpha,
            on_expand,
        }
    }

    fn card_count(&self) -> usize {
        self.children.len().saturating_sub(1)
    }

    fn settled_expanded(&self) -> bool {
        self.expanded
            && self.p_header >= 0.999
            && self.p_lead >= 0.999
            && self.p_cards.iter().all(|&p| p >= 0.999)
    }

    fn card_progress(&self, card_idx: usize) -> f32 {
        if card_idx == 0 {
            self.p_lead
        } else {
            self.p_cards.get(card_idx - 1).copied().unwrap_or(self.p_lead)
        }
    }

    /// Where the foot of older card `i` is seen, from the group's top.
    fn card_foot(&self, card_idx: usize, h_hdr: f32, h_cards: &[f32]) -> f32 {
        let (y_col, y_exp) = self.card_y_range(card_idx, h_hdr, h_cards, true);
        y_col + (y_exp - y_col) * self.card_progress(card_idx) + h_cards[card_idx]
    }

    /// Where older card `i` starts to be drawn, from the group's top: at the
    /// lowest foot of the cards before it, under its round corners. `lead` is
    /// the front card's foot, `w` a card's width, `x` how far in from a
    /// card's full side: the round corners leave less open the further in.
    fn drawn_from(&self, card_idx: usize, x: f32, lead: f32, w: f32, h_hdr: f32, h_cards: &[f32]) -> f32 {
        let under = super::nevoa::foot_under;
        (1..card_idx)
            .map(|i| self.card_foot(i, h_hdr, h_cards) - under(x - card_side(i, self.card_progress(i), w)))
            .fold(lead - under(x), f32::max)
    }

    /// What is drawn of older card `i`, as columns `(x, top)` from its side to
    /// its middle, the same on both sides: they follow the round corners of
    /// the cards before it, so that no more of it than that lies under their
    /// glass. One column where nothing of those corners is open.
    fn drawn_columns(&self, card_idx: usize, lead: f32, w: f32, h_hdr: f32, h_cards: &[f32]) -> Vec<(f32, f32)> {
        let own = card_side(card_idx, self.card_progress(card_idx), w);
        let r = super::nevoa::card_radius();
        let mut columns: Vec<(f32, f32)> = Vec::with_capacity(CORNER_STEPS.len());
        for step in CORNER_STEPS {
            let x = own + r * step;
            let top = self.drawn_from(card_idx, x, lead, w, h_hdr, h_cards);
            if columns.last().is_none_or(|&(_, before)| top - before > 0.5) {
                columns.push((x, top));
            }
        }
        columns
    }

    /// Computes collapsed and expanded Y positions for card `i` (`0..n`).
    fn card_y_range(&self, card_idx: usize, h_hdr: f32, h_cards: &[f32], include_hover: bool) -> (f32, f32) {
        let y_exp_0 = h_hdr + self.row_spacing;
        if card_idx == 0 {
            return (0.0, y_exp_0);
        }
        let mut y_exp = y_exp_0;
        for &h in &h_cards[..card_idx] {
            y_exp += h + self.row_spacing;
        }
        let lift = if include_hover {
            let rest = (1.0 - self.p_lead).clamp(0.0, 1.0);
            match card_idx {
                1 => 1.5 * self.hover_lift * rest,
                _ => 3.0 * self.hover_lift * rest,
            }
        } else {
            0.0
        };
        let peek = if card_idx == 1 { PEEK_H } else { PEEK_H2 };
        let y_col = h_cards[0] + peek + lift - h_cards[card_idx];
        (y_col, y_exp)
    }
}

impl<M: Clone + 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for NotificationDeck<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let w = limits.max().width;
        let child_limits = layout::Limits::new(Size::new(w, 0.0), Size::new(w, f32::INFINITY));

        let hdr_node = self.children[0]
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &child_limits)
            .move_to(Point::ORIGIN);
        let h_hdr = hdr_node.size().height;

        let n = self.card_count();
        let mut raw_cards = Vec::with_capacity(n);
        let mut h_cards = Vec::with_capacity(n);
        for i in 0..n {
            let node = self.children[1 + i]
                .as_widget_mut()
                .layout(&mut tree.children[1 + i], renderer, &child_limits);
            h_cards.push(node.size().height);
            raw_cards.push(node);
        }

        let mut nodes = Vec::with_capacity(n + 1);
        nodes.push(hdr_node);

        let mut total_h = h_cards.first().copied().unwrap_or(0.0);
        for (i, node) in raw_cards.into_iter().enumerate() {
            let pi = self.card_progress(i);
            let (y_col_layout, y_exp) = self.card_y_range(i, h_hdr, &h_cards, false);
            let y_layout = y_col_layout + (y_exp - y_col_layout) * pi;
            let bottom = y_layout + h_cards[i];
            if bottom > total_h {
                total_h = bottom;
            }
            nodes.push(node.move_to(Point::new(0.0, y_layout.max(0.0))));
        }

        layout::Node::with_children(Size::new(w, total_h.max(1.0)), nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.traverse(&mut |operation| {
            for ((child, state), child_layout) in
                self.children.iter_mut().zip(&mut tree.children).zip(layout.children())
            {
                child.as_widget_mut().operate(state, child_layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let mut layouts = layout.children();
        let Some(hdr_layout) = layouts.next() else { return };
        let card_layouts: Vec<Layout<'_>> = layouts.collect();

        if !self.expanded {
            // Collapsed (or collapsing): only the lead card receives pointer
            // interaction so peeking back cards never trigger hover/activate.
            if let Some(&lead_layout) = card_layouts.first() {
                self.children[1].as_widget_mut().update(
                    &mut tree.children[1],
                    event,
                    lead_layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
                // Clicking directly on the peeking bottom rims also expands the stack.
                if !shell.is_event_captured() {
                    if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
                        if cursor.is_over(layout.bounds()) && !cursor.is_over(lead_layout.bounds()) {
                            if let Some(msg) = self.on_expand.clone() {
                                shell.publish(msg);
                                shell.capture_event();
                            }
                        }
                    }
                }
            }
            return;
        }

        // Expanded (or expanding): dispatch front-to-back so overlapping cards
        // mid-animation never steal hover/clicks from the card in front of them.
        let mut occluded = false;

        // 1. Lead card (front-most)
        if let Some(&lead_layout) = card_layouts.first() {
            let lead_over = cursor.is_over(lead_layout.bounds());
            self.children[1].as_widget_mut().update(
                &mut tree.children[1],
                event,
                lead_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if lead_over {
                occluded = true;
            }
        }

        // 2. Group header ("Show less" & clear-group ×)
        if self.p_header > 0.25 {
            let hdr_cursor = if occluded { mouse::Cursor::Unavailable } else { cursor };
            let hdr_over = hdr_cursor.is_over(hdr_layout.bounds());
            self.children[0].as_widget_mut().update(
                &mut tree.children[0],
                event,
                hdr_layout,
                hdr_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if hdr_over {
                occluded = true;
            }
        }

        // 3. Older cards in front-to-back order (card[1], card[2], ...)
        for i in 1..card_layouts.len() {
            let c_layout = card_layouts[i];
            let c_cursor = if occluded { mouse::Cursor::Unavailable } else { cursor };
            let c_over = c_cursor.is_over(c_layout.bounds());
            self.children[1 + i].as_widget_mut().update(
                &mut tree.children[1 + i],
                event,
                c_layout,
                c_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if c_over {
                occluded = true;
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let mut layouts = layout.children();
        let Some(hdr_layout) = layouts.next() else { return mouse::Interaction::None };
        let card_layouts: Vec<Layout<'_>> = layouts.collect();

        if !self.expanded {
            if let Some(&lead_layout) = card_layouts.first() {
                let lead_i = self.children[1].as_widget().mouse_interaction(
                    &tree.children[1],
                    lead_layout,
                    cursor,
                    viewport,
                    renderer,
                );
                if lead_i != mouse::Interaction::None {
                    return lead_i;
                }
            }
            if cursor.is_over(layout.bounds()) {
                return mouse::Interaction::Pointer;
            }
            return mouse::Interaction::None;
        }

        // Expanded: front-to-back hit priority (lead -> header -> older cards).
        if let Some(&lead_layout) = card_layouts.first() {
            if cursor.is_over(lead_layout.bounds()) {
                return self.children[1].as_widget().mouse_interaction(
                    &tree.children[1],
                    lead_layout,
                    cursor,
                    viewport,
                    renderer,
                );
            }
        }
        if self.p_header > 0.25 && cursor.is_over(hdr_layout.bounds()) {
            return self.children[0].as_widget().mouse_interaction(
                &tree.children[0],
                hdr_layout,
                cursor,
                viewport,
                renderer,
            );
        }
        for i in 1..card_layouts.len() {
            if cursor.is_over(card_layouts[i].bounds()) {
                return self.children[1 + i].as_widget().mouse_interaction(
                    &tree.children[1 + i],
                    card_layouts[i],
                    cursor,
                    viewport,
                    renderer,
                );
            }
        }
        mouse::Interaction::None
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut layouts = layout.children();
        let Some(hdr_layout) = layouts.next() else { return };
        let card_layouts: Vec<Layout<'_>> = layouts.collect();
        let n = card_layouts.len();
        if n == 0 {
            return;
        }

        // Fast settled-expanded path: zero extra layers, zero transforms.
        if self.settled_expanded() {
            self.children[0].as_widget().draw(&tree.children[0], renderer, theme, style, hdr_layout, cursor, viewport);
            for i in 0..n {
                self.children[1 + i].as_widget().draw(
                    &tree.children[1 + i],
                    renderer,
                    theme,
                    style,
                    card_layouts[i],
                    cursor,
                    viewport,
                );
            }
            return;
        }

        let h_hdr = hdr_layout.bounds().height;
        let h_cards: Vec<f32> = card_layouts.iter().map(|l| l.bounds().height).collect();
        let card0_bounds = card_layouts[0].bounds();
        let card0_visual_top = card0_bounds.y + CLOSE_OVERHANG + 2.0;
        let opaque_cards = self.card_alpha >= 0.97;
        let expanded_vp = viewport.expand(64.0);

        // 1. Older cards drawn STRICTLY BACK-TO-FRONT so each card physically
        //    slides out from behind the card above it with intact rounded
        //    corners and full drop shadows.
        for i in (1..n).rev() {
            let pi = self.card_progress(i);
            let pi_clamped = pi.clamp(0.0, 1.0);

            let opacity = if kit::nevoa() {
                // As opaque as the front one all the way: any fainter, and
                // lume-comp takes it for a shadow and does not blur the
                // window behind it. The third on lie under the second's foot
                // until they move.
                if i > 2 && pi <= 0.001 { 0.0 } else { 1.0 }
            } else {
                match i {
                    1 if opaque_cards => 1.0,
                    1 => 0.76 + 0.24 * pi_clamped,
                    2 if opaque_cards => 1.0,
                    2 => 0.54 + 0.46 * pi_clamped,
                    _ => smoothstep(0.04, 0.36, pi),
                }
            };
            if opacity <= 0.003 {
                continue;
            }

            let s = card_scale(i, pi);

            let (y_col_vis, y_exp) = self.card_y_range(i, h_hdr, &h_cards, true);
            let y_vis = y_col_vis + (y_exp - y_col_vis) * pi;
            let (y_col_lay, _) = self.card_y_range(i, h_hdr, &h_cards, false);
            let y_lay = (y_col_lay + (y_exp - y_col_lay) * pi).max(0.0);
            let dy = y_vis - y_lay;

            let b = card_layouts[i].bounds();
            // Anchor scale at visual card's bottom-center so left/right inset
            // is perfectly symmetric (accounting for CLOSE_OVERHANG on left)
            // and the bottom peek edge hits the exact target pixel.
            let cx = b.x + CLOSE_OVERHANG + (b.width - CLOSE_OVERHANG) * 0.5;
            let cy = b.y + b.height;

            let visual_h = (b.height - CLOSE_OVERHANG).max(0.0) * s;
            let visual_top = (cy + dy) - visual_h;
            // Only the band the rounded foot before it leaves open is drawn:
            // through that card's glass, the older card's opaque frame would
            // show. Today's look minds the lead card alone.
            let foot = card0_bounds.y + card0_bounds.height;
            let clips = if kit::nevoa() {
                // Every card before it is glass: this one's words would show
                // among theirs.
                let origin = hdr_layout.bounds().y;
                let w = b.width - CLOSE_OVERHANG;
                let mut columns = self.drawn_columns(i, foot - origin, w, h_hdr, &h_cards);
                for (_, top) in &mut columns {
                    *top = (*top + origin).max(card0_visual_top);
                }
                if columns.iter().all(|&(_, top)| visual_top >= top) {
                    vec![*viewport]
                } else {
                    column_clips(&columns, *viewport, b.x + CLOSE_OVERHANG, w)
                }
            } else {
                let behind = (foot - pill::corner()).max(card0_visual_top);
                if visual_top < behind && pi_clamped < 0.95 {
                    let top = behind.max(viewport.y);
                    let bottom = viewport.y + viewport.height;
                    vec![Rectangle { y: top, height: (bottom - top).max(0.0), ..*viewport }]
                } else {
                    vec![*viewport]
                }
            };

            let need_xform = (s - 1.0).abs() > 0.0005 || dy.abs() > 0.01;
            let transform = Transformation::translate(cx, cy + dy)
                * Transformation::scale(s)
                * Transformation::translate(-cx, -cy);

            let child_cursor = if self.expanded { cursor } else { mouse::Cursor::Unavailable };

            let rest_shade = if kit::nevoa() {
                super::nevoa::depth_shade(self.shade, i)
            } else if self.dark {
                Color::from_rgba(0.0, 0.0, 0.0, match i { 1 => 0.22, 2 => 0.38, _ => 0.44 })
            } else {
                Color::from_rgba(0.06, 0.09, 0.16, match i { 1 => 0.07, 2 => 0.13, _ => 0.16 })
            };
            let depth_dim = rest_shade.a * (1.0 - pi_clamped).powf(1.25);

            // Cut in columns, each asks the card only for what is in it.
            let in_columns = clips.len() > 1;
            let seen = |clip: &Rectangle| Rectangle {
                x: cx + (clip.x - cx) / s,
                y: cy + (clip.y - cy - dy) / s,
                width: clip.width / s,
                height: clip.height / s,
            };

            for clip in &clips {
                renderer.with_layer(*clip, |renderer| {
                    let card_vp = if in_columns { seen(clip) } else if need_xform { expanded_vp } else { *viewport };
                    let draw_card = |renderer: &mut cosmic::Renderer| {
                        if need_xform {
                            renderer.with_transformation(transform, |renderer| {
                                self.children[1 + i].as_widget().draw(
                                    &tree.children[1 + i],
                                    renderer,
                                    theme,
                                    style,
                                    card_layouts[i],
                                    child_cursor,
                                    &card_vp,
                                );
                            });
                        } else {
                            self.children[1 + i].as_widget().draw(
                                &tree.children[1 + i],
                                renderer,
                                theme,
                                style,
                                card_layouts[i],
                                child_cursor,
                                &card_vp,
                            );
                        }
                    };
                    if opacity < 0.999 {
                        renderer.with_opacity(opacity, draw_card);
                    } else {
                        draw_card(renderer);
                    }
                });
            }

            // Recessed ambient-occlusion shade cast by the cards in front;
            // lifts smoothly to 0 as this card fans out into full light.
            if depth_dim > 0.004 {
                let shade = Color { a: depth_dim * opacity, ..rest_shade };
                let quad_bounds = Rectangle {
                    x: b.x + CLOSE_OVERHANG,
                    y: b.y + CLOSE_OVERHANG,
                    width: (b.width - CLOSE_OVERHANG).max(0.0),
                    height: (b.height - CLOSE_OVERHANG).max(0.0),
                };
                for clip in &clips {
                    renderer.with_layer(*clip, |renderer| {
                        let paint = |renderer: &mut cosmic::Renderer| {
                            renderer.fill_quad(
                                renderer::Quad {
                                    bounds: quad_bounds,
                                    border: Border { radius: pill::corner().into(), ..Default::default() },
                                    ..Default::default()
                                },
                                Background::Color(shade),
                            );
                        };
                        if need_xform {
                            renderer.with_transformation(transform, paint);
                        } else {
                            paint(renderer);
                        }
                    });
                }
            }
        }

        // 2. Group header drawn behind the lead card while emerging/retreating,
        //    so it naturally reveals from behind the lead card's top edge with
        //    zero clipping or text slicing.
        let hdr_alpha = if self.expanded {
            smoothstep(0.08, 0.78, self.p_header)
        } else {
            smoothstep(0.22, 0.94, self.p_header)
        };
        if hdr_alpha > 0.003 {
            let hb = hdr_layout.bounds();
            let ph = self.p_header.clamp(0.0, 1.0);
            let hdr_slide_y = (1.0 - ph) * 12.0;
            let hdr_scale = 0.955 + 0.045 * ph;
            let hcx = hb.x + CLOSE_OVERHANG + (hb.width - CLOSE_OVERHANG) * 0.5;
            let hcy = hb.y + hb.height * 0.5;
            let h_transform = Transformation::translate(hcx, hcy + hdr_slide_y)
                * Transformation::scale(hdr_scale)
                * Transformation::translate(-hcx, -hcy);
            let hdr_cursor = if self.expanded && self.p_header > 0.25 {
                cursor
            } else {
                mouse::Cursor::Unavailable
            };
            renderer.with_layer(*viewport, |renderer| {
                renderer.with_opacity(hdr_alpha, |renderer| {
                    renderer.with_transformation(h_transform, |renderer| {
                        self.children[0].as_widget().draw(
                            &tree.children[0],
                            renderer,
                            theme,
                            style,
                            hdr_layout,
                            hdr_cursor,
                            &expanded_vp,
                        );
                    });
                });
            });
        }

        // 3. Lead card (card[0]) drawn LAST so it stays crisply on top of both
        //    the tucking older cards and the emerging/retreating header.
        renderer.with_layer(*viewport, |renderer| {
            self.children[1].as_widget().draw(
                &tree.children[1],
                renderer,
                theme,
                style,
                card_layouts[0],
                cursor,
                viewport,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        overlay::from_children(&mut self.children, tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        for ((child, child_state), child_layout) in
            self.children.iter().zip(&state.children).zip(layout.children())
        {
            child
                .as_widget()
                .drag_destinations(child_state, child_layout, renderer, dnd_rectangles);
        }
    }
}

impl<'a, M: Clone + 'static> From<NotificationDeck<'a, M>> for Element<'a, M> {
    fn from(deck: NotificationDeck<'a, M>) -> Self {
        Element::new(deck)
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn ease_out_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytical_spring_reaches_target_and_reverses_smoothly() {
        let mut s = Spring::still(0.0);
        s.set_target(1.0, 16.2, 0.87);
        assert!(s.running());

        let mut max_pos = 0.0_f32;
        for _ in 0..80 {
            s.step(1.0 / 60.0);
            max_pos = max_pos.max(s.pos);
        }
        assert!(!s.running());
        assert_eq!(s.pos, 1.0);
        assert!(max_pos < 1.01, "expected subtle cushion, got {max_pos}");

        // Mid-flight reversal preserves velocity continuity.
        let mut mid = Spring::still(0.0);
        mid.set_target(1.0, 16.2, 0.87);
        for _ in 0..8 {
            mid.step(1.0 / 60.0);
        }
        let pos_before = mid.pos;
        let vel_before = mid.vel;
        assert!(pos_before > 0.2 && pos_before < 0.9);
        assert!(vel_before > 0.0);

        mid.set_target(0.0, 19.2, 0.98);
        assert_eq!(mid.pos, pos_before);
        assert_eq!(mid.vel, vel_before);
        for _ in 0..80 {
            mid.step(1.0 / 60.0);
        }
        assert!(!mid.running());
        assert_eq!(mid.pos, 0.0);
    }

    #[test]
    fn group_spring_cascades_and_settles() {
        let mut g = GroupSpring::still(false, 3);
        g.set_expanded(true, 3, true);
        for _ in 0..6 {
            g.step(1.0 / 60.0);
        }
        // Cards fan out progressively: card 0 leads card 1 which leads card 2.
        assert!(g.cards[0].pos > g.cards[1].pos);
        assert!(g.cards[1].pos > g.cards[2].pos);

        for _ in 0..120 {
            g.step(1.0 / 60.0);
        }
        assert!(g.is_settled_expanded());

        g.set_expanded(false, 3, true);
        for _ in 0..100 {
            g.step(1.0 / 60.0);
        }
        assert!(g.is_settled_collapsed());
    }

    /// Opening, closing, and turned back on the way: no card is drawn over
    /// one before it but under its round corners, and with up to five every
    /// card's foot is seen below the last one's.
    #[test]
    fn every_card_is_drawn_from_the_lowest_foot_before_it() {
        let h_all = [74.0, 114.0, 74.0, 114.0, 114.0, 74.0, 114.0];
        for n in 3..=7 {
            let h_cards = &h_all[..n];
            let mut g = GroupSpring::still(false, n - 1);
            for (expanded, frames) in [(true, 120), (false, 120), (true, 9), (false, 7), (true, 120)] {
                g.set_expanded(expanded, n - 1, true);
                for _ in 0..frames {
                    g.step(1.0 / 60.0);
                    let mut children: Vec<Element<'_, ()>> = Vec::new();
                    children.resize_with(n + 1, || cosmic::widget::Space::new().into());
                    let hdr = children.remove(0);
                    let deck = NotificationDeck::new(hdr, children, expanded, &g, 12.0, true, Color::BLACK, 0.86, None);
                    let (_, open) = deck.card_y_range(0, 26.0, h_cards, false);
                    let lead = open * deck.p_lead + h_cards[0];
                    let feet: Vec<f32> = (1..n).map(|i| deck.card_foot(i, 26.0, h_cards)).collect();
                    for i in 1..n {
                        let columns = deck.drawn_columns(i, lead, 394.0, 26.0, h_cards);
                        let lowest = feet[..i - 1].iter().copied().fold(lead, f32::max);
                        let (_, side) = columns[0];
                        let (_, middle) = columns[columns.len() - 1];
                        assert!(side >= lowest - super::super::nevoa::card_radius(), "{n} cards, {i}: {side} over {lowest}");
                        assert!(middle >= lowest - super::super::nevoa::FOOT_UNDER - 0.51, "{n} cards, {i}: {middle} over {lowest}");
                        if n <= 5 && i > 1 && deck.card_progress(i) > 0.04 {
                            assert!(feet[i - 1] >= feet[i - 2], "{n} cards, {expanded}: {feet:?}");
                        }
                    }
                }
            }
        }
    }

    /// The columns cover the area below them once: glass drawn twice would
    /// show as a line.
    #[test]
    fn the_columns_of_a_card_neither_overlap_nor_leave_a_gap() {
        let area = Rectangle { x: 0.0, y: 10.0, width: 440.0, height: 500.0 };
        for columns in [vec![(23.0, 80.0)], vec![(4.0, 80.0), (6.0, 88.0), (9.0, 92.0), (14.0, 97.0)]] {
            let mut clips = column_clips(&columns, area, 26.0, 394.0);
            clips.sort_by(|a, b| a.x.total_cmp(&b.x));
            assert_eq!(clips.len(), columns.len() * 2 - 1);
            let mut x = area.x;
            for c in &clips {
                assert!((c.x - x).abs() < 0.001, "{} after {x}", c.x);
                assert_eq!(c.y + c.height, area.y + area.height);
                x = c.x + c.width;
            }
            assert!((x - area.width).abs() < 0.001);
            assert_eq!((clips[0].y, clips[clips.len() - 1].y), (80.0, 80.0));
        }
    }

    /// The words of the older cards wait while no more of them is seen than
    /// the room under their buttons: under the pointer, in the click's own
    /// frame, and once more at the end of the way back.
    #[test]
    fn older_cards_get_their_words_as_they_come_into_sight() {
        const UNDER_BUTTONS: f32 = 8.0;
        let h_cards = [74.0, 114.0, 114.0, 114.0, 114.0];
        let mut g = GroupSpring::still(false, 4);
        g.set_hover_lift(true, true);
        g.step(1.0 / 60.0);
        assert!((0..4).all(|i| !g.shows_content(i)));
        g.set_expanded(true, 4, true);
        assert!((0..4).all(|i| !g.shows_content(i)), "the frame of the click");
        g.step(1.0 / 60.0);
        assert!(g.shows_content(0), "the next one");
        g.set_hover_lift(false, false);
        for expanded in [true, false] {
            g.set_expanded(expanded, 4, true);
            for _ in 0..120 {
                g.step(1.0 / 240.0);
                let mut children: Vec<Element<'_, ()>> = Vec::new();
                children.resize_with(6, || cosmic::widget::Space::new().into());
                let hdr = children.remove(0);
                let deck = NotificationDeck::new(hdr, children, expanded, &g, 12.0, true, Color::BLACK, 0.86, None);
                let (_, open) = deck.card_y_range(0, 26.0, &h_cards, false);
                let mut before = open * deck.p_lead + h_cards[0];
                for i in 1..5 {
                    let foot = deck.card_foot(i, 26.0, &h_cards);
                    if !g.shows_content(i - 1) {
                        assert!(foot - before <= UNDER_BUTTONS, "{i}, {expanded}: {} seen", foot - before);
                    }
                    before = before.max(foot);
                }
            }
        }
        assert!((0..4).all(|i| !g.shows_content(i)), "closed again");
    }
}
