// SPDX-License-Identifier: GPL-3.0-or-later
//! Native GPU Markdown parser & renderer on `pulldown_cmark` + `libcosmic`/`lume-ui`.
//!
//! Safely handles partial / in-progress Markdown during live LLM streaming without
//! panicking or flickering, and renders fenced code blocks with a language badge and
//! a clickable Copy button.

use cosmic::Element;
use cosmic::iced::font::{Family, Style as FontStyle, Weight};
use cosmic::iced::widget::text::{LineHeight, Span, Wrapping};
use cosmic::iced::widget::{rich_text, span};
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Padding};
use cosmic::widget::{self, container, text};
use lume_ui::palette::Palette;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::icons;

/// Intermediate parsed Markdown blocks (tested independently of GPU rendering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading { level: u8, inlines: Vec<MdInline> },
    Paragraph(Vec<MdInline>),
    CodeBlock { lang: String, code: String },
    BlockQuote(Vec<MdBlock>),
    List { ordered: bool, start: u64, items: Vec<ListItem> },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdInline {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct InlineStyle {
    bold: usize,
    italic: usize,
    strike: usize,
    link: Option<String>,
}

/// Parse Markdown (including incomplete streaming fragments) into clean [`MdBlock`]s.
pub fn parse(source: &str) -> Vec<MdBlock> {
    if source.trim().is_empty() {
        return Vec::new();
    }
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(source, opts);

    enum Container {
        Root(Vec<MdBlock>),
        BlockQuote(Vec<MdBlock>),
        List { ordered: bool, start: u64, items: Vec<ListItem> },
        Item { checked: Option<bool>, blocks: Vec<MdBlock> },
        Heading { level: u8, inlines: Vec<MdInline> },
        Paragraph(Vec<MdInline>),
        CodeBlock { lang: String, code: String },
    }

    let mut stack: Vec<Container> = vec![Container::Root(Vec::new())];
    let mut style = InlineStyle::default();

    let push_block = |stack: &mut Vec<Container>, block: MdBlock| {
        for frame in stack.iter_mut().rev() {
            match frame {
                Container::Root(v) | Container::BlockQuote(v) | Container::Item { blocks: v, .. } => {
                    v.push(block);
                    return;
                }
                _ => {}
            }
        }
    };

    let push_inline = |stack: &mut Vec<Container>, inline: MdInline| {
        if inline.text.is_empty() {
            return;
        }
        // If we are inside an Item or Root without an open Paragraph (e.g. tight list item),
        // open a synthetic Paragraph on top of the stack.
        match stack.last() {
            Some(Container::Paragraph(_)) | Some(Container::Heading { .. }) => {}
            Some(Container::CodeBlock { .. }) => return,
            _ => {
                stack.push(Container::Paragraph(Vec::new()));
            }
        }
        match stack.last_mut() {
            Some(Container::Paragraph(v)) | Some(Container::Heading { inlines: v, .. }) => {
                if let Some(last) = v.last_mut()
                    && last.bold == inline.bold
                    && last.italic == inline.italic
                    && last.strikethrough == inline.strikethrough
                    && last.code == inline.code
                    && last.link == inline.link
                    && !inline.code
                {
                    last.text.push_str(&inline.text);
                } else {
                    v.push(inline);
                }
            }
            _ => {}
        }
    };

    let flush_synthetic_paragraph = |stack: &mut Vec<Container>| {
        if let Some(Container::Paragraph(_)) = stack.last()
            && let Some(Container::Paragraph(inlines)) = stack.pop()
            && !inlines.is_empty()
        {
            push_block(stack, MdBlock::Paragraph(inlines));
        }
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    stack.push(Container::Paragraph(Vec::new()));
                }
                Tag::Heading { level, .. } => {
                    flush_synthetic_paragraph(&mut stack);
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    stack.push(Container::Heading { level: lvl, inlines: Vec::new() });
                }
                Tag::BlockQuote(_) => {
                    flush_synthetic_paragraph(&mut stack);
                    stack.push(Container::BlockQuote(Vec::new()));
                }
                Tag::CodeBlock(kind) => {
                    flush_synthetic_paragraph(&mut stack);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    stack.push(Container::CodeBlock { lang, code: String::new() });
                }
                Tag::List(first) => {
                    flush_synthetic_paragraph(&mut stack);
                    stack.push(Container::List {
                        ordered: first.is_some(),
                        start: first.unwrap_or(1),
                        items: Vec::new(),
                    });
                }
                Tag::Item => {
                    stack.push(Container::Item { checked: None, blocks: Vec::new() });
                }
                Tag::Strong => style.bold += 1,
                Tag::Emphasis => style.italic += 1,
                Tag::Strikethrough => style.strike += 1,
                Tag::Link { dest_url, .. } => {
                    style.link = Some(dest_url.into_string());
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    if let Some(Container::Paragraph(inlines)) = stack.pop()
                        && !inlines.is_empty()
                    {
                        push_block(&mut stack, MdBlock::Paragraph(inlines));
                    }
                }
                TagEnd::Heading(_) => {
                    if let Some(Container::Heading { level, inlines }) = stack.pop()
                        && !inlines.is_empty()
                    {
                        push_block(&mut stack, MdBlock::Heading { level, inlines });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    flush_synthetic_paragraph(&mut stack);
                    if let Some(Container::BlockQuote(blocks)) = stack.pop()
                        && !blocks.is_empty()
                    {
                        push_block(&mut stack, MdBlock::BlockQuote(blocks));
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(Container::CodeBlock { lang, mut code }) = stack.pop() {
                        if code.ends_with('\n') {
                            code.pop();
                        }
                        push_block(&mut stack, MdBlock::CodeBlock { lang, code });
                    }
                }
                TagEnd::Item => {
                    flush_synthetic_paragraph(&mut stack);
                    if let Some(Container::Item { checked, blocks }) = stack.pop()
                        && let Some(Container::List { items, .. }) = stack.last_mut()
                    {
                        items.push(ListItem { checked, blocks });
                    }
                }
                TagEnd::List(_) => {
                    flush_synthetic_paragraph(&mut stack);
                    if let Some(Container::List { ordered, start, items }) = stack.pop()
                        && !items.is_empty()
                    {
                        push_block(&mut stack, MdBlock::List { ordered, start, items });
                    }
                }
                TagEnd::Strong => style.bold = style.bold.saturating_sub(1),
                TagEnd::Emphasis => style.italic = style.italic.saturating_sub(1),
                TagEnd::Strikethrough => style.strike = style.strike.saturating_sub(1),
                TagEnd::Link => style.link = None,
                _ => {}
            },
            Event::Text(t) => {
                if let Some(Container::CodeBlock { code, .. }) = stack.last_mut() {
                    code.push_str(&t);
                } else {
                    push_inline(
                        &mut stack,
                        MdInline {
                            text: t.into_string(),
                            bold: style.bold > 0,
                            italic: style.italic > 0,
                            strikethrough: style.strike > 0,
                            code: false,
                            link: style.link.clone(),
                        },
                    );
                }
            }
            Event::Code(c) => {
                push_inline(
                    &mut stack,
                    MdInline {
                        text: c.into_string(),
                        bold: style.bold > 0,
                        italic: style.italic > 0,
                        strikethrough: style.strike > 0,
                        code: true,
                        link: style.link.clone(),
                    },
                );
            }
            Event::SoftBreak => {
                if let Some(Container::CodeBlock { code, .. }) = stack.last_mut() {
                    code.push('\n');
                } else {
                    push_inline(
                        &mut stack,
                        MdInline {
                            text: " ".to_string(),
                            bold: style.bold > 0,
                            italic: style.italic > 0,
                            strikethrough: style.strike > 0,
                            code: false,
                            link: style.link.clone(),
                        },
                    );
                }
            }
            Event::HardBreak => {
                if let Some(Container::CodeBlock { code, .. }) = stack.last_mut() {
                    code.push('\n');
                } else {
                    push_inline(
                        &mut stack,
                        MdInline {
                            text: "\n".to_string(),
                            bold: false,
                            italic: false,
                            strikethrough: false,
                            code: false,
                            link: None,
                        },
                    );
                }
            }
            Event::Rule => {
                flush_synthetic_paragraph(&mut stack);
                push_block(&mut stack, MdBlock::Rule);
            }
            Event::TaskListMarker(checked) => {
                for frame in stack.iter_mut().rev() {
                    if let Container::Item { checked: slot, .. } = frame {
                        *slot = Some(checked);
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    // Drain any unclosed containers (e.g. mid-stream open fence or paragraph).
    while stack.len() > 1 {
        let Some(top) = stack.pop() else { break };
        match top {
            Container::Paragraph(inlines) if !inlines.is_empty() => {
                push_block(&mut stack, MdBlock::Paragraph(inlines));
            }
            Container::Heading { level, inlines } if !inlines.is_empty() => {
                push_block(&mut stack, MdBlock::Heading { level, inlines });
            }
            Container::CodeBlock { lang, mut code } => {
                if code.ends_with('\n') {
                    code.pop();
                }
                push_block(&mut stack, MdBlock::CodeBlock { lang, code });
            }
            Container::BlockQuote(blocks) if !blocks.is_empty() => {
                push_block(&mut stack, MdBlock::BlockQuote(blocks));
            }
            Container::Item { checked, blocks } => {
                if let Some(Container::List { items, .. }) = stack.last_mut() {
                    items.push(ListItem { checked, blocks });
                } else if !blocks.is_empty() {
                    for b in blocks {
                        push_block(&mut stack, b);
                    }
                }
            }
            Container::List { ordered, start, items } if !items.is_empty() => {
                push_block(&mut stack, MdBlock::List { ordered, start, items });
            }
            _ => {}
        }
    }

    match stack.pop() {
        Some(Container::Root(blocks)) => blocks,
        _ => Vec::new(),
    }
}

/// Extract the spoken quote from a `BlockQuote` if it starts with `Say this:`
/// (case-insensitive, with or without bold `**Say this:**` or leading `✦`).
pub fn extract_say_this(blocks: &[MdBlock]) -> Option<String> {
    let mut raw = String::new();
    collect_plain_text(blocks, &mut raw);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip optional leading sparkle / decorative marker and whitespace.
    let stripped = trimmed
        .trim_start_matches(|c: char| matches!(c, '✦' | '★' | '✨' | '•' | '*' | '-') || c.is_whitespace());

    // Match "say this" case-insensitively on ASCII boundary.
    let prefix_len = "say this".len();
    if stripped.len() < prefix_len {
        return None;
    }
    if !stripped.is_char_boundary(prefix_len)
        || !stripped[..prefix_len].eq_ignore_ascii_case("say this")
    {
        return None;
    }

    let after_label = stripped[prefix_len..].trim_start();
    let after_colon = after_label.strip_prefix(':')?;
    let mut quote = after_colon.trim();

    // Unwrap a single balanced pair of straight or curly double quotes if present.
    if quote.len() >= 2 {
        if let Some(inner) = quote.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            quote = inner.trim();
        } else if let Some(inner) = quote.strip_prefix('“').and_then(|s| s.strip_suffix('”')) {
            quote = inner.trim();
        }
    }

    Some(quote.to_string())
}

fn collect_plain_text(blocks: &[MdBlock], out: &mut String) {
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        match block {
            MdBlock::Heading { inlines, .. } | MdBlock::Paragraph(inlines) => {
                for seg in inlines {
                    out.push_str(&seg.text);
                }
            }
            MdBlock::CodeBlock { code, .. } => {
                out.push_str(code);
            }
            MdBlock::BlockQuote(inner) => {
                collect_plain_text(inner, out);
            }
            MdBlock::List { items, .. } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    collect_plain_text(&item.blocks, out);
                }
            }
            MdBlock::Rule => {}
        }
    }
}

/// Render Markdown into a LumeOS-styled [`Element`] with a configurable font scale (`1.0` = default).
pub fn view_scaled<'a, M: Clone + 'static>(
    source: &str,
    palette: &Palette,
    copied_text: Option<&str>,
    font_scale: f32,
    on_copy: impl Fn(String) -> M + Copy + 'static,
    on_link: impl Fn(String) -> M + Copy + 'static,
) -> Element<'a, M> {
    let scale = font_scale.clamp(0.8, 1.6);
    let blocks = parse(source);
    if blocks.is_empty() {
        return text(source.to_string())
            .size(lume_ui::text::px(13.0 * scale))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(palette.fg))
            .into();
    }
    render_blocks(&blocks, palette, copied_text, scale, 0, false, on_copy, on_link)
}

#[allow(clippy::too_many_arguments)]
fn render_blocks<'a, M: Clone + 'static>(
    blocks: &[MdBlock],
    palette: &Palette,
    copied_text: Option<&str>,
    scale: f32,
    depth: usize,
    in_list: bool,
    on_copy: impl Fn(String) -> M + Copy + 'static,
    on_link: impl Fn(String) -> M + Copy + 'static,
) -> Element<'a, M> {
    let mut children: Vec<Element<'a, M>> = Vec::with_capacity(blocks.len());
    for (idx, block) in blocks.iter().enumerate() {
        children.push(render_block(
            block,
            palette,
            copied_text,
            scale,
            depth,
            idx == 0,
            in_list,
            on_copy,
            on_link,
        ));
    }
    widget::column::with_children(children)
        .spacing(if in_list { 5 } else { 9 })
        .width(Length::Fill)
        .into()
}

#[allow(clippy::too_many_arguments)]
fn render_block<'a, M: Clone + 'static>(
    block: &MdBlock,
    palette: &Palette,
    copied_text: Option<&str>,
    scale: f32,
    depth: usize,
    is_first: bool,
    in_list: bool,
    on_copy: impl Fn(String) -> M + Copy + 'static,
    on_link: impl Fn(String) -> M + Copy + 'static,
) -> Element<'a, M> {
    match block {
        MdBlock::Heading { level, inlines } => {
            let (base_size, weight) = match level {
                1 => (15.5 * scale, Weight::Semibold),
                2 => (14.0 * scale, Weight::Semibold),
                _ => (13.0 * scale, Weight::Semibold),
            };
            let spans = build_spans(inlines, palette, base_size, Some(weight));
            let rich = rich_text(spans)
                .size(lume_ui::text::px(base_size))
                .line_height(LineHeight::Relative(1.32))
                .wrapping(Wrapping::WordOrGlyph)
                .class(cosmic::style::Text::Color(palette.fg))
                .on_link_click(on_link);
            let top = if is_first { 0.0 } else { 4.0 };
            container(rich)
                .width(Length::Fill)
                .padding(Padding { top, right: 0.0, bottom: 0.0, left: 0.0 })
                .into()
        }
        MdBlock::Paragraph(inlines) => {
            let size = (if in_list { 12.5 } else { 13.0 }) * scale;
            let para_color = if in_list {
                Color {
                    a: palette.fg.a * if palette.dark { 0.80 } else { 0.82 },
                    ..palette.fg
                }
            } else {
                palette.fg
            };
            let spans = build_spans(inlines, palette, size, None);
            rich_text(spans)
                .size(lume_ui::text::px(size))
                .line_height(LineHeight::Relative(1.48))
                .wrapping(Wrapping::WordOrGlyph)
                .class(cosmic::style::Text::Color(para_color))
                .on_link_click(on_link)
                .width(Length::Fill)
                .into()
        }
        MdBlock::CodeBlock { lang, code } => {
            render_code_block(lang, code, palette, copied_text, scale, on_copy)
        }
        MdBlock::BlockQuote(inner) => {
            if let Some(quote) = extract_say_this(inner) {
                return render_say_this_card(&quote, palette, copied_text, scale, on_copy);
            }
            let bg = if palette.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.045)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.035)
            };
            let edge = if palette.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.09)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.09)
            };
            let body = render_blocks(
                inner,
                palette,
                copied_text,
                scale,
                depth + 1,
                false,
                on_copy,
                on_link,
            );
            container(body)
                .width(Length::Fill)
                .padding(Padding { top: 7.0, right: 12.0, bottom: 7.0, left: 12.0 })
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Color(bg)),
                        border: Border {
                            radius: 9.0.into(),
                            width: 1.0,
                            color: edge,
                        },
                        ..Default::default()
                    }
                })))
                .into()
        }
        MdBlock::List { ordered, start, items } => {
            let mut rows: Vec<Element<'a, M>> = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let marker_str = if let Some(checked) = item.checked {
                    if checked { "☑".to_string() } else { "☐".to_string() }
                } else if *ordered {
                    format!("{}.", start + i as u64)
                } else if depth == 0 {
                    "•".to_string()
                } else {
                    "◦".to_string()
                };
                let marker_color = if item.checked == Some(true) {
                    palette.success
                } else {
                    palette.fg_subtle
                };
                let marker = container(
                    text(marker_str)
                        .size(lume_ui::text::px(12.0 * scale))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(marker_color)),
                )
                .width(if *ordered { 20.0 } else { 12.0 })
                .align_x(Alignment::End);

                let content = render_blocks(
                    &item.blocks,
                    palette,
                    copied_text,
                    scale,
                    depth + 1,
                    true,
                    on_copy,
                    on_link,
                );
                rows.push(
                    widget::row::with_children(vec![marker.into(), content])
                        .spacing(7)
                        .width(Length::Fill)
                        .align_y(Alignment::Start)
                        .into(),
                );
            }
            let indent = if depth > 0 { 8.0 } else { 2.0 };
            container(widget::column::with_children(rows).spacing(5).width(Length::Fill))
                .width(Length::Fill)
                .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: indent })
                .into()
        }
        MdBlock::Rule => {
            let color = palette.card.divider;
            container(widget::Space::new())
                .width(Length::Fill)
                .height(1.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Color(color)),
                        ..Default::default()
                    }
                })))
                .into()
        }
    }
}

/// Signature sober Cluely × LumeOS `✦ Say this` card:
/// neutral elevated plate + 1px edge + 2.5px accent left hairline rail + Copy button.
fn render_say_this_card<'a, M: Clone + 'static>(
    quote: &str,
    palette: &Palette,
    copied_text: Option<&str>,
    scale: f32,
    on_copy: impl Fn(String) -> M + Copy + 'static,
) -> Element<'a, M> {
    let dark = palette.dark;
    let plate = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.055)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.045)
    };
    let edge = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.11)
    };

    let is_copied = !quote.is_empty() && copied_text.is_some_and(|c| c == quote);
    let btn_fg = if is_copied { palette.success } else { palette.fg_subtle };
    let btn_hover = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.095)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let btn_pressed = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.12)
    };
    let btn_style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 5.0.into();
        s.text_color = Some(btn_fg);
        s.icon_color = Some(btn_fg);
        s
    };

    let copy_icon = if is_copied { &*icons::CHECK } else { &*icons::COPY };
    let copy_label = if is_copied { "Copied" } else { "Copy" };
    let copy_btn = widget::button::custom(
        widget::row::with_children(vec![
            icons::glyph(copy_icon, 11.0, btn_fg),
            text(copy_label)
                .size(lume_ui::text::px(11.0))
                .font(Font { weight: Weight::Medium, ..cosmic::font::default() })
                .class(cosmic::style::Text::Color(btn_fg))
                .into(),
        ])
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding([2, 6])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| btn_style(None)),
        disabled: Box::new(move |_| btn_style(None)),
        hovered: Box::new(move |_, _| btn_style(Some(btn_hover))),
        pressed: Box::new(move |_, _| btn_style(Some(btn_pressed))),
    })
    .on_press(on_copy(quote.to_string()));

    let header_row = widget::row::with_children(vec![
        text("✦ SAY THIS")
            .size(lume_ui::text::px(10.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(palette.fg_subtle))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        copy_btn.into(),
    ])
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let quote_font = Font {
        weight: Weight::Medium,
        ..cosmic::font::default()
    };
    let quote_text = text(quote.to_string())
        .size(lume_ui::text::px(13.2 * scale))
        .line_height(LineHeight::Relative(1.5))
        .font(quote_font)
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(palette.fg))
        .width(Length::Fill);

    container(
        widget::column::with_children(vec![header_row.into(), quote_text.into()])
            .spacing(4)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 9.0,
        right: 12.0,
        bottom: 10.0,
        left: 12.0,
    })
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(plate)),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: edge,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn render_code_block<'a, M: Clone + 'static>(
    lang: &str,
    code: &str,
    palette: &Palette,
    copied_text: Option<&str>,
    scale: f32,
    on_copy: impl Fn(String) -> M + Copy + 'static,
) -> Element<'a, M> {
    let dark = palette.dark;
    let card_bg = if dark {
        Color::from_rgba(10.0 / 255.0, 12.0 / 255.0, 16.0 / 255.0, 0.72)
    } else {
        Color::from_rgba(235.0 / 255.0, 239.0 / 255.0, 246.0 / 255.0, 0.86)
    };
    let divider_col = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let border_color = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.11)
    };
    let lang_label = if lang.is_empty() {
        "code".to_string()
    } else {
        lang.to_ascii_lowercase()
    };

    let is_copied = copied_text.is_some_and(|c| c == code);
    let btn_fg = if is_copied { palette.success } else { palette.fg_subtle };
    let btn_hover = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.095)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let btn_pressed = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.12)
    };
    let btn_style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 5.0.into();
        s.text_color = Some(btn_fg);
        s.icon_color = Some(btn_fg);
        s
    };

    let copy_icon = if is_copied { &*icons::CHECK } else { &*icons::COPY };
    let copy_label = if is_copied { "Copied" } else { "Copy" };
    let copy_btn = widget::button::custom(
        widget::row::with_children(vec![
            icons::glyph(copy_icon, 11.0, btn_fg),
            text(copy_label)
                .size(lume_ui::text::px(11.0))
                .font(Font { weight: Weight::Medium, ..cosmic::font::default() })
                .class(cosmic::style::Text::Color(btn_fg))
                .into(),
        ])
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding([2, 6])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| btn_style(None)),
        disabled: Box::new(move |_| btn_style(None)),
        hovered: Box::new(move |_, _| btn_style(Some(btn_hover))),
        pressed: Box::new(move |_, _| btn_style(Some(btn_pressed))),
    })
    .on_press(on_copy(code.to_string()));

    let mono_font = Font {
        family: Family::Name(lume_ui::text::MONO_FAMILY),
        weight: Weight::Normal,
        ..Font::DEFAULT
    };

    let header = container(
        widget::row::with_children(vec![
            text(lang_label)
                .size(lume_ui::text::px(11.0))
                .font(mono_font)
                .class(cosmic::style::Text::Color(palette.fg_subtle))
                .into(),
            widget::Space::new().width(Length::Fill).into(),
            copy_btn.into(),
        ])
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(28.0)
    .align_y(Alignment::Center)
    .padding([0, 10]);

    let sep = container(widget::Space::new())
        .width(Length::Fill)
        .height(1.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(divider_col)),
                ..Default::default()
            }
        })));

    let code_body = container(
        text(code.to_string())
            .size(lume_ui::text::px(11.5 * scale))
            .line_height(LineHeight::Relative(1.48))
            .font(mono_font)
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(palette.fg)),
    )
    .width(Length::Fill)
    .padding([9, 12]);

    container(
        widget::column::with_children(vec![header.into(), sep.into(), code_body.into()])
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .clip(true)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(card_bg)),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: border_color,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn build_spans<'a>(
    inlines: &[MdInline],
    palette: &Palette,
    base_size: f32,
    default_weight: Option<Weight>,
) -> Vec<Span<'a, String, Font>> {
    let base_font = cosmic::font::default();
    let inline_code_bg = if palette.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.095)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let inline_code_edge = if palette.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.11)
    };

    // IMPORTANT: Keep per-span `.color(...)` unset for normal/bold/code text so every glyph
    // inherits the paragraph color passed to `fill_paragraph()`, which scales cleanly with
    // `renderer.with_opacity(...)` during Ghost mode, overlay fades, and card animations.
    inlines
        .iter()
        .map(|seg| {
            let mut s: Span<'a, String, Font> = span(seg.text.clone());
            if seg.code {
                s = s
                    .font(Font {
                        family: Family::Name(lume_ui::text::MONO_FAMILY),
                        weight: if seg.bold { Weight::Semibold } else { Weight::Normal },
                        ..Font::DEFAULT
                    })
                    .size(lume_ui::text::px((base_size - 1.0).max(11.0)))
                    .background(Background::Color(inline_code_bg))
                    .border(Border {
                        radius: 5.0.into(),
                        width: 1.0,
                        color: inline_code_edge,
                    })
                    .padding(Padding { top: 0.5, right: 4.5, bottom: 0.5, left: 4.5 });
            } else {
                let weight = if seg.bold {
                    Weight::Semibold
                } else {
                    default_weight.unwrap_or(Weight::Normal)
                };
                let font_style = if seg.italic { FontStyle::Italic } else { FontStyle::Normal };
                s = s.font(Font { weight, style: font_style, ..base_font });
                if let Some(url) = &seg.link {
                    s = s.color(palette.link).underline(true).link(url.clone());
                }
            }
            if seg.strikethrough {
                s = s.strikethrough(true);
            }
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_paragraphs_and_inlines() {
        let src = "# Title\n\nSay **this** with *emphasis* and `inline_code` or [docs](https://example.com).";
        let blocks = parse(src);
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[0], MdBlock::Heading { level: 1, .. }));
        match &blocks[1] {
            MdBlock::Paragraph(inlines) => {
                assert!(inlines.iter().any(|i| i.bold && i.text == "this"));
                assert!(inlines.iter().any(|i| i.italic && i.text == "emphasis"));
                assert!(inlines.iter().any(|i| i.code && i.text == "inline_code"));
                assert!(inlines
                    .iter()
                    .any(|i| i.link.as_deref() == Some("https://example.com") && i.text == "docs"));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_lists_blockquotes_and_fenced_code() {
        let src = "> Remember the metric.\n\n- First\n- Second\n\n```rust\nfn main() {}\n```";
        let blocks = parse(src);
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[0], MdBlock::BlockQuote(_)));
        if let MdBlock::BlockQuote(inner) = &blocks[0] {
            assert_eq!(extract_say_this(inner), None);
        }
        assert!(matches!(&blocks[1], MdBlock::List { ordered: false, items, .. } if items.len() == 2));
        assert_eq!(
            blocks[2],
            MdBlock::CodeBlock {
                lang: "rust".to_string(),
                code: "fn main() {}".to_string(),
            }
        );
    }

    #[test]
    fn parses_say_this_blockquote_variants() {
        let cases = [
            (
                "> **Say this:** We isolate capture on a dedicated PipeWire thread.",
                "We isolate capture on a dedicated PipeWire thread.",
            ),
            (
                "> ✦ **Say this:** \"We keep memory flat via a 32-frame ring buffer.\"",
                "We keep memory flat via a 32-frame ring buffer.",
            ),
            (
                "> SAY THIS: “Latency stays under 200ms end-to-end.”",
                "Latency stays under 200ms end-to-end.",
            ),
            (
                "> **✦ Say this**: Yes, PipeWire falls back automatically.",
                "Yes, PipeWire falls back automatically.",
            ),
            (
                "> say this: Keep it crisp.",
                "Keep it crisp.",
            ),
        ];

        for (src, expected) in cases {
            let blocks = parse(src);
            assert_eq!(blocks.len(), 1, "unexpected block count for {src:?}");
            match &blocks[0] {
                MdBlock::BlockQuote(inner) => {
                    assert_eq!(
                        extract_say_this(inner).as_deref(),
                        Some(expected),
                        "failed for {src:?}"
                    );
                }
                other => panic!("expected BlockQuote for {src:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn handles_partial_streaming_markdown_safely() {
        for partial in [
            "Here is **an unclosed bold",
            "Inline `unclosed code",
            "```python\ndef hello():\n    print(\"hi",
            "> Quote with **bold\n- Bullet item",
            "> **Say this:** We isolate capt",
            "> **Say this:**",
            "> **Say this:** \"Unclosed quote streaming",
            "1. First\n2. Second **streaming",
        ] {
            let blocks = parse(partial);
            assert!(!blocks.is_empty(), "failed to parse partial: {partial:?}");
        }

        // Verify streaming Say this prefix extracts partial spoken text safely.
        let blocks = parse("> **Say this:** We isolate capt");
        if let MdBlock::BlockQuote(inner) = &blocks[0] {
            assert_eq!(extract_say_this(inner).as_deref(), Some("We isolate capt"));
        } else {
            panic!("expected BlockQuote");
        }
    }
}
