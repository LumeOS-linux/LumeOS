//! lume: tells whether a frame is the one already on screen.
//!
//! A program with several windows redraws them all on every message, though
//! most look the same. Presenting one anyway costs a GPU pass here and, in
//! the compositor, damage over the whole surface (and a new blur behind it).
use crate::core::{Color, Rectangle, Transformation};
#[cfg(any(feature = "svg", feature = "image"))]
use crate::core::{Image, Svg};
use crate::graphics::mesh::Mesh;
use crate::graphics::text::{Text, editor, paragraph};
use crate::layer;
use crate::text;
use crate::triangle;

use rustc_hash::FxHasher;
use std::hash::{Hash, Hasher};

/// What a frame looks like, short of drawing it.
#[derive(Debug)]
pub struct Fingerprint {
    hash: u64,
    /// The texts hashed by address, held so that no other text can take the
    /// address of one that is gone and pass for it.
    _paragraphs: Vec<paragraph::Weak>,
    _editors: Vec<editor::Weak>,
}

impl PartialEq for Fingerprint {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
    }
}

impl Fingerprint {
    /// `None` when a layer holds something that cannot be compared (custom
    /// shaders, raw text buffers): such a frame always counts as new.
    pub fn new(
        layers: &layer::Stack,
        physical_size: crate::core::Size<u32>,
        scale_factor: f64,
        background: Color,
    ) -> Option<Self> {
        let mut state = State {
            hasher: FxHasher::default(),
            paragraphs: Vec::new(),
            editors: Vec::new(),
        };

        state.hasher.write_u32(physical_size.width);
        state.hasher.write_u32(physical_size.height);
        state.hasher.write_u64(scale_factor.to_bits());
        state.color(background);

        for layer in layers.iter() {
            if layer.is_empty() {
                continue;
            }

            if !layer.primitives.is_empty() {
                return None;
            }

            state.rectangle(layer.bounds);
            layer.quads.hash(&mut state.hasher);

            for item in &layer.triangles {
                state.triangles(item);
            }

            #[cfg(any(feature = "svg", feature = "image"))]
            for image in &layer.images {
                state.image(image);
            }

            for item in &layer.text {
                match item {
                    text::Item::Group {
                        transformation,
                        text,
                    } => {
                        state.hasher.write_u8(0);
                        state.transformation(*transformation);

                        for text in text {
                            state.text(text)?;
                        }
                    }
                    text::Item::Cached {
                        transformation,
                        cache,
                    } => {
                        state.hasher.write_u8(1);
                        state.transformation(*transformation);
                        cache.key().hash(&mut state.hasher);
                    }
                }
            }
        }

        Some(Self {
            hash: state.hasher.finish(),
            _paragraphs: state.paragraphs,
            _editors: state.editors,
        })
    }
}

struct State {
    hasher: FxHasher,
    paragraphs: Vec<paragraph::Weak>,
    editors: Vec<editor::Weak>,
}

impl State {
    fn float(&mut self, value: f32) {
        self.hasher.write_u32(value.to_bits());
    }

    fn floats(&mut self, values: &[f32]) {
        for value in values {
            self.float(*value);
        }
    }

    fn color(&mut self, color: Color) {
        self.floats(&[color.r, color.g, color.b, color.a]);
    }

    fn rectangle(&mut self, r: Rectangle) {
        self.floats(&[r.x, r.y, r.width, r.height]);
    }

    fn transformation(&mut self, transformation: Transformation) {
        self.floats(&<[f32; 16]>::from(transformation));
    }

    #[cfg(any(feature = "svg", feature = "image"))]
    fn image(&mut self, image: &crate::image::Image) {
        match image {
            crate::image::Image::Raster {
                image:
                    Image {
                        handle,
                        filter_method,
                        rotation,
                        border_radius,
                        opacity,
                        snap,
                    },
                bounds,
                clip_bounds,
            } => {
                self.hasher.write_u8(0);
                handle.id().hash(&mut self.hasher);
                std::mem::discriminant(filter_method).hash(&mut self.hasher);
                self.float(rotation.0);
                self.floats(&<[f32; 4]>::from(*border_radius));
                self.float(*opacity);
                self.hasher.write_u8(*snap as u8);
                self.rectangle(*bounds);
                self.rectangle(*clip_bounds);
            }
            crate::image::Image::Vector {
                svg:
                    Svg {
                        handle,
                        color,
                        rotation,
                        opacity,
                        border_radius,
                        snap,
                    },
                bounds,
                clip_bounds,
            } => {
                self.hasher.write_u8(1);
                self.hasher.write_u64(handle.id());
                self.hasher.write_u8(color.is_some() as u8);
                self.color(color.unwrap_or(Color::TRANSPARENT));
                self.float(rotation.0);
                self.float(*opacity);
                self.floats(border_radius);
                self.hasher.write_u8(*snap as u8);
                self.rectangle(*bounds);
                self.rectangle(*clip_bounds);
            }
        }
    }

    fn triangles(&mut self, item: &triangle::Item) {
        match item {
            triangle::Item::Group {
                transformation,
                meshes,
            } => {
                self.hasher.write_u8(0);
                self.transformation(*transformation);

                for mesh in meshes {
                    match mesh {
                        Mesh::Solid {
                            buffers,
                            transformation,
                            clip_bounds,
                        } => {
                            self.hasher
                                .write(bytemuck::cast_slice(&buffers.vertices));
                            self.hasher
                                .write(bytemuck::cast_slice(&buffers.indices));
                            self.transformation(*transformation);
                            self.rectangle(*clip_bounds);
                        }
                        Mesh::Gradient {
                            buffers,
                            transformation,
                            clip_bounds,
                        } => {
                            self.hasher
                                .write(bytemuck::cast_slice(&buffers.vertices));
                            self.hasher
                                .write(bytemuck::cast_slice(&buffers.indices));
                            self.transformation(*transformation);
                            self.rectangle(*clip_bounds);
                        }
                    }
                }
            }
            triangle::Item::Cached {
                transformation,
                cache,
            } => {
                self.hasher.write_u8(1);
                self.transformation(*transformation);
                cache.id().hash(&mut self.hasher);
                self.hasher.write_usize(cache.version());
            }
        }
    }

    fn text(&mut self, text: &Text) -> Option<()> {
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds,
                transformation,
            } => {
                self.hasher.write_u8(0);
                self.hasher.write_usize(paragraph.key());
                self.floats(&[position.x, position.y]);
                self.color(*color);
                self.rectangle(*clip_bounds);
                self.transformation(*transformation);
                self.paragraphs.push(paragraph.clone());
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds,
                transformation,
            } => {
                self.hasher.write_u8(1);
                self.hasher.write_usize(editor.key());
                self.floats(&[position.x, position.y]);
                self.color(*color);
                self.rectangle(*clip_bounds);
                self.transformation(*transformation);
                self.editors.push(editor.clone());
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                clip_bounds,
            } => {
                self.hasher.write_u8(2);
                content.hash(&mut self.hasher);
                self.rectangle(*bounds);
                self.color(*color);
                self.floats(&[size.0, line_height.0]);
                font.hash(&mut self.hasher);
                align_x.hash(&mut self.hasher);
                align_y.hash(&mut self.hasher);
                shaping.hash(&mut self.hasher);
                self.rectangle(*clip_bounds);
            }
            Text::Raw { .. } => return None,
        }

        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::text::Paragraph as _;
    use crate::core::{
        Background, Font, Pixels, Point, Size, alignment, renderer, text,
    };
    use crate::graphics::text::Paragraph;

    const BOUNDS: Rectangle = Rectangle {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 40.0,
    };

    fn paragraph(content: &str) -> Paragraph {
        Paragraph::with_text(text::Text {
            content,
            bounds: Size::new(100.0, 40.0),
            size: Pixels(12.0),
            line_height: text::LineHeight::default(),
            font: Font::DEFAULT,
            align_x: text::Alignment::Left,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::Basic,
            wrapping: text::Wrapping::None,
            ellipsize: text::Ellipsize::None,
        })
    }

    fn frame(
        stack: &mut layer::Stack,
        color: Color,
        paragraph: &Paragraph,
        size: u32,
    ) -> Fingerprint {
        stack.reset(BOUNDS);
        let (layer, transformation) = stack.current_mut();
        layer.draw_quad(
            renderer::Quad {
                bounds: BOUNDS,
                ..renderer::Quad::default()
            },
            Background::Color(color),
            transformation,
        );
        layer.draw_paragraph(
            paragraph,
            Point::ORIGIN,
            Color::WHITE,
            BOUNDS,
            transformation,
        );
        stack.flush();

        Fingerprint::new(stack, Size::new(size, 40), 1.0, Color::TRANSPARENT)
            .expect("comparable")
    }

    #[test]
    fn only_a_different_frame_is_damage() {
        let mut stack = layer::Stack::new();
        let label = paragraph("Wi-Fi");

        let shown = frame(&mut stack, Color::BLACK, &label, 100);
        assert_eq!(shown, frame(&mut stack, Color::BLACK, &label, 100));
        assert_ne!(shown, frame(&mut stack, Color::WHITE, &label, 100));
        assert_ne!(shown, frame(&mut stack, Color::BLACK, &label, 101));
    }

    /// The label is replaced by another: its memory must not be handed to
    /// the new one while the old frame is the one on screen.
    #[test]
    fn a_new_text_never_passes_for_the_old_one() {
        let mut stack = layer::Stack::new();
        let mut label = paragraph("10:41");
        let mut shown = frame(&mut stack, Color::BLACK, &label, 100);

        for minute in 42..60 {
            drop(label);
            label = paragraph(&format!("10:{minute}"));
            let next = frame(&mut stack, Color::BLACK, &label, 100);
            assert_ne!(shown, next);
            shown = next;
        }
    }

    #[test]
    fn a_resized_text_is_damage() {
        let mut stack = layer::Stack::new();
        let mut label = paragraph("a longer label");
        let shown = frame(&mut stack, Color::BLACK, &label, 100);
        label.resize(Size::new(40.0, 40.0));
        assert_ne!(shown, frame(&mut stack, Color::BLACK, &label, 100));
    }
}
