// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a drawing app keeps its tools and its colours, and nothing of how the pointer moves: `lapis.rs` does that. Excalidraw is the
//! first one. Its keys, names and colours are after its public source (`Tools.tsx`, `keyboardNavHandlers.ts`, `colors.ts`, MIT).

use lume_dive_lines::scene::{Area, Color, Hue};

use crate::scene::{Element, Scene};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Rectangle,
    Ellipse,
    Arrow,
    /// A click for each corner.
    Line,
    /// Along the way of the pointer.
    Pencil,
    Text,
    Selection,
}

/// Which of the two colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Paints {
    Fill,
    Line,
}

/// A button by the names it has in the languages known here.
pub(crate) type Names = &'static [&'static str];

pub(crate) struct Board {
    /// In the title of its window.
    title: &'static str,
    tools: &'static [(Tool, &'static str, Names)],
    /// The tool stays after a shape, and what was drawn is not selected: a colour chosen then is of the next shape alone.
    pub(crate) lock: (&'static str, Names),
    /// What only the panel of some tools has. A browser that the Dive asks for its tree in the light mode never tells that a button is down
    /// (`AXObject::Serialize` goes back before `SetCheckedState`), so what is there is all that tells the tool. Measured on 24/12/2026.
    marks: Marks,
    /// Tools whose key may go out again at once: it lets go of what is chosen and changes nothing else (measured on 24/12/2026). With the
    /// arrow it would change the kind of arrow.
    pub(crate) again: &'static [Tool],
    /// What opens the colours, and the button that tells whether they are open.
    fill: (&'static str, Names),
    line: (&'static str, Names),
    /// Straight strokes, sharp corners. Pressed once, with [`Tool::Rectangle`].
    pub(crate) plain: &'static [Names],
    /// The buttons of the panel that were seen to have the keyboard right after a click (24/12/2026), so without it nothing is drawn. Any
    /// other one is pressed twice, and what it changes may be missing: that is how the shape looks, and not which one it is.
    pub(crate) sure: &'static [&'static str],
    /// An even fill, which is there once there is a fill.
    pub(crate) solid: Names,
    pub(crate) middle: Names,
    /// The one at the bottom, which the free area ends above.
    zoom: Names,
    /// What stands in the middle of a board that has nothing on it, and never on another: it goes away with the first tool.
    welcome: Names,
    /// Two clicks closer than this, in pixels, are one place.
    pub(crate) one_place: f64,
    /// A stroke that is shorter is none.
    pub(crate) shortest: f64,
    /// The height of a letter of a name and of a title, in pixels.
    pub(crate) letters: [f64; 2],
    pub(crate) sizes: [Names; 2],
}

struct Marks {
    /// Of all shapes with straight strokes: rectangle, ellipse, arrow and line, and neither pencil nor text.
    form: Names,
    /// Of those with corners: rectangle and line, and not the ellipse.
    corners: Names,
    arrow: Names,
    pencil: Names,
    text: Names,
    /// The kinds of fill, as soon as there is one.
    fills: Names,
    /// There while something on the board is chosen, and then a colour would be for that.
    chosen: Names,
    /// The words under the bar, which are all that tells the line from the rectangle.
    line: &'static [&'static str],
    /// How they begin while a line is open.
    open_line: &'static [&'static str],
}

const EXCALIDRAW: Board = Board {
    title: "excalidraw",
    tools: &[
        (Tool::Rectangle, "r", &["Rectangle", "Retângulo"]),
        (Tool::Ellipse, "o", &["Ellipse", "Elipse"]),
        (Tool::Arrow, "a", &["Arrow", "Flecha", "Seta"]),
        (Tool::Line, "l", &["Line", "Linha"]),
        (Tool::Pencil, "p", &["Draw", "Desenhar"]),
        (Tool::Text, "t", &["Text", "Texto"]),
        (Tool::Selection, "v", &["Selection", "Seleção"]),
    ],
    lock: ("q", &["Keep selected tool active after drawing", "Manter ativa a ferramenta selecionada após desenhar"]),
    marks: Marks {
        form: &["Architect", "Arquiteto"],
        corners: &["Sharp", "Pontudo"],
        arrow: &["Sharp arrow", "Seta afiada"],
        pencil: &["Constant", "Constante"],
        text: &["Center", "Centralizar"],
        fills: &["Cross-hatch", "Hachura cruzada"],
        chosen: &["Duplicate", "Duplicar", "Delete", "Apagar", "Excluir"],
        line: &["Click to start multiple points, drag for single line", "Clique para iniciar vários pontos, arraste para uma única linha"],
        open_line: &["Click on last point", "Clique no último ponto"],
    },
    again: &[Tool::Rectangle, Tool::Ellipse, Tool::Line, Tool::Pencil, Tool::Text],
    fill: ("g", &["Background", "Fundo", "Show background color picker", "Exibir seletor de cores do fundo"]),
    line: ("s", &["Stroke", "Contorno", "Show stroke color picker", "Exibir seletor de cores do traço"]),
    plain: &[&["Architect", "Arquiteto"], &["Sharp", "Pontudo"]],
    sure: &["Architect", "Sharp"],
    solid: &["Solid", "Sólido"],
    middle: &["Center", "Centralizar"],
    zoom: &["Zoom in", "Aumentar zoom"],
    welcome: &["Open", "Abrir", "Help", "Ajuda", "Live collaboration", "Colaboração ao vivo"],
    one_place: 9.0,
    shortest: 21.0,
    letters: [20.0, 28.0],
    sizes: [&["Medium", "Médio"], &["Large", "Grande"]],
};

/// Whether `address` is of the drawing site itself: its host and no other, by https and at its own port. What a title says does not count.
pub(crate) fn is_its_address(address: &str) -> bool {
    const HOST: &str = "excalidraw.com";
    let Ok(url) = reqwest::Url::parse(address.trim()) else { return false };
    url.scheme() == "https" && url.host_str() == Some(HOST) && url.port().is_none() && url.username().is_empty() && url.password().is_none()
}

impl Board {
    /// The one that the window shows. It has to have all of its tools at hand: a small window hides them.
    pub(crate) fn of(scene: &Scene) -> Option<&'static Self> {
        [&EXCALIDRAW].into_iter().find(|board| board.is_in(scene))
    }

    pub(crate) fn is_in(&self, scene: &Scene) -> bool {
        scene.title.to_lowercase().contains(self.title) && self.tools.iter().all(|(_, _, names)| named(scene, names).is_some())
    }

    /// Whether no tool that draws is in hand and nothing on the board is chosen: then there is no panel at all.
    pub(crate) fn rests(&self, scene: &Scene) -> bool {
        self.is_in(scene) && [self.line.1, self.marks.form, self.marks.pencil, self.marks.text, self.marks.chosen].iter().all(|names| named(scene, names).is_none())
    }

    /// Whether the panel is the one of `tool`, with nothing on the board chosen. Two things it cannot tell. The rectangle and the line have
    /// the same one: see [`Self::is_help_of_line`]. And that nothing is chosen, as well as the ellipse, is known only by
    /// what is not there: so one reading is not enough.
    pub(crate) fn holds(&self, scene: &Scene, tool: Tool) -> bool {
        let has = |names: Names| named(scene, names).is_some();
        let marks = &self.marks;
        let (form, corners, arrow, pencil, text) = (has(marks.form), has(marks.corners), has(marks.arrow), has(marks.pencil), has(marks.text));
        let wanted = match tool {
            Tool::Rectangle | Tool::Line => (true, true, false, false, false),
            Tool::Ellipse => (true, false, false, false, false),
            Tool::Arrow => (true, false, true, false, false),
            Tool::Pencil => (false, false, false, true, false),
            Tool::Text => (false, false, false, false, true),
            Tool::Selection => return self.rests(scene),
        };
        self.is_in(scene) && has(self.line.1) && !has(marks.chosen) && (form, corners, arrow, pencil, text) == wanted
    }

    /// Whether something on the board is chosen, by the user or by a shape that was just drawn.
    pub(crate) fn has_chosen(&self, scene: &Scene) -> bool {
        named(scene, self.marks.chosen).is_some()
    }

    /// Whether the panel has the kinds of fill. The strokes have a `solid` of their own, which is there always.
    pub(crate) fn has_a_fill(&self, scene: &Scene) -> bool {
        named(scene, self.marks.fills).is_some()
    }

    /// Whether the words of the page have the help of the line.
    pub(crate) fn is_help_of_line(&self, words: &str) -> bool {
        words.lines().any(|line| self.marks.line.contains(&line.trim()))
    }

    /// Whether the words of the page have the help of a line that waits for its next corner.
    pub(crate) fn is_help_of_open_line(&self, words: &str) -> bool {
        words.lines().any(|line| self.marks.open_line.iter().any(|begins| line.trim().starts_with(begins)))
    }

    /// The same for whichever of them the page has.
    pub(crate) fn has_an_open_line(words: &str) -> bool {
        [&EXCALIDRAW].into_iter().any(|board| board.is_help_of_open_line(words))
    }

    /// Whether a window of this title shows one of them, by the title alone.
    pub(crate) fn is_titled(title: &str) -> bool {
        let title = title.to_lowercase();
        [&EXCALIDRAW].into_iter().any(|board| title.contains(board.title))
    }

    pub(crate) fn tool(&self, tool: Tool) -> (&'static str, Names) {
        let (_, key, names) = self.tools.iter().find(|(this, ..)| *this == tool).expect("every tool is in the table");
        (key, names)
    }

    pub(crate) fn paints(&self, paints: Paints) -> (&'static str, Names) {
        match paints {
            Paints::Fill => self.fill,
            Paints::Line => self.line,
        }
    }

    /// The keys that choose `color` once the colours are open.
    pub(crate) fn color(&self, color: Color) -> Vec<String> {
        let family = match color.hue {
            Hue::White => "w",
            Hue::Black => "r",
            Hue::Gray => "e",
            Hue::Brown => "t",
            Hue::Cyan => "a",
            Hue::Blue => "s",
            Hue::Violet => "d",
            Hue::Purple => "f",
            Hue::Pink => "g",
            Hue::Green => "z",
            Hue::Teal => "x",
            Hue::Yellow => "c",
            Hue::Orange => "v",
            Hue::Red => "b",
        };
        let shade = (!matches!(color.hue, Hue::White | Hue::Black)).then(|| format!("shift+{}", color.shade.clamp(1, 5)));
        std::iter::once(family.to_string()).chain(shade).collect()
    }

    /// Whether `area` of the screen has the welcome of an empty board.
    pub(crate) fn welcomes(&self, scene: &Scene, area: &Area) -> bool {
        scene.elements.iter().filter(|e| !e.offscreen).any(|e| {
            let ((x, y), name) = (e.rect.center(), e.name.trim().to_lowercase());
            let is_in = x > area.x && x < area.x + area.w && y > area.y && y < area.y + area.h;
            is_in && self.welcome.iter().any(|wanted| name.strip_prefix(&wanted.to_lowercase()).is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '.', '…'])))
        })
    }

    /// What no bar and no panel covers, in points of the screen: x, y, width and height. `window` is the whole of it.
    pub(crate) fn free(&self, scene: &Scene, window: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
        let (left, top, right, bottom) = (window.0, window.1, window.0 + window.2, window.1 + window.3);
        let bar = named(scene, self.tool(Tool::Rectangle).1).map_or(top + 60.0, |e| e.rect.y + e.rect.h);
        // The panel shows while a tool is chosen, and it is at the left. As wide as it was measured, when it says nothing of itself.
        let panel = named(scene, self.line.1).filter(|e| e.rect.x < left + window.2 / 4.0).map_or(left + 211.0, |e| (e.rect.x + 183.0).max(left + 211.0));
        let foot = named(scene, self.zoom).filter(|e| e.rect.y > top + window.3 / 2.0).map_or(bottom - 52.0, |e| e.rect.y);
        // Under the bar the app writes a line of help for the line, the arrow, the pencil and the text (`HintViewer`). The rectangle has none.
        let (x, y) = (panel + 19.0, bar + 44.0);
        (x, y, right - 20.0 - x, foot - 14.0 - y)
    }
}

/// The button with one of these names, whole or before the key that the app writes after it.
pub(crate) fn named<'a>(scene: &'a Scene, names: &[&str]) -> Option<&'a Element> {
    let is = |e: &&Element| {
        let name = e.name.trim();
        names.iter().any(|wanted| name.to_lowercase().strip_prefix(&wanted.to_lowercase()).is_some_and(|rest| rest.is_empty() || rest.starts_with(" —") || rest.starts_with(" -")))
    };
    scene.elements.iter().filter(|e| !e.offscreen && !e.menu).find(is)
}
