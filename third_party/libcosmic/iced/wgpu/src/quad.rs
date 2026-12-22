mod gradient;
mod solid;

use gradient::Gradient;
use solid::Solid;

use crate::core::{Background, Rectangle, Transformation};
use crate::graphics;
use crate::graphics::color;

use bytemuck::{Pod, Zeroable};

use std::mem;

const INITIAL_INSTANCES: usize = 32;

/// The properties of a quad.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct Quad {
    /// The position of the [`Quad`].
    pub position: [f32; 2],

    /// The size of the [`Quad`].
    pub size: [f32; 2],

    /// The border color of the [`Quad`], in __linear RGB__.
    pub border_color: color::Packed,

    /// The border radii of the [`Quad`].
    pub border_radius: [f32; 4],

    /// The border width of the [`Quad`].
    pub border_width: f32,

    /// The shadow color of the [`Quad`].
    pub shadow_color: color::Packed,

    /// The shadow offset of the [`Quad`].
    pub shadow_offset: [f32; 2],

    /// The shadow blur radius of the [`Quad`].
    pub shadow_blur_radius: f32,

    /// Whether the [`Quad`] should be snapped to the pixel grid.
    pub snap: u32,
}

#[derive(Debug, Clone)]
pub struct Pipeline {
    solid: solid::Pipeline,
    gradient: gradient::Pipeline,
    constant_layout: wgpu::BindGroupLayout,
}

#[derive(Default)]
pub struct State {
    layers: Vec<Layer>,
    prepare_layer: usize,
    layer_trim: crate::buffer::LayerTrim,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prepare(
        &mut self,
        pipeline: &Pipeline,
        device: &wgpu::Device,
        belt: &mut wgpu::util::StagingBelt,
        encoder: &mut wgpu::CommandEncoder,
        quads: &Batch,
        transformation: Transformation,
        scale: f32,
    ) {
        if self.layers.len() <= self.prepare_layer {
            self.layers
                .push(Layer::new(device, &pipeline.constant_layout));
        }

        let layer = &mut self.layers[self.prepare_layer];
        layer.prepare(device, encoder, belt, quads, transformation, scale);

        self.prepare_layer += 1;
    }

    pub fn render<'a>(
        &'a self,
        pipeline: &'a Pipeline,
        layer: usize,
        bounds: Rectangle<u32>,
        quads: &Batch,
        render_pass: &mut wgpu::RenderPass<'a>,
    ) {
        if let Some(layer) = self.layers.get(layer) {
            render_pass.set_scissor_rect(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            );

            let mut solid_offset = 0;
            let mut gradient_offset = 0;

            for (kind, count) in &quads.order {
                match kind {
                    Kind::Solid if crate::prof::SKIP.solid => {
                        solid_offset += count;
                    }
                    Kind::Gradient if crate::prof::SKIP.gradient => {
                        gradient_offset += count;
                    }
                    Kind::Solid => {
                        pipeline.solid.render(
                            render_pass,
                            &layer.constants,
                            &layer.solid,
                            solid_offset..(solid_offset + count),
                        );

                        solid_offset += count;
                    }
                    Kind::Gradient => {
                        pipeline.gradient.render(
                            render_pass,
                            &layer.constants,
                            &layer.gradient,
                            gradient_offset..(gradient_offset + count),
                        );

                        gradient_offset += count;
                    }
                }
            }
        }
    }

    pub fn trim(&mut self) {
        if let Some(keep) = self.layer_trim.trim_len(
            self.layers.len(),
            self.prepare_layer,
            crate::core::time::Instant::now(),
        ) {
            self.layers.truncate(keep);
        }

        self.prepare_layer = 0;
    }
}

impl Pipeline {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Pipeline {
        let constant_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("iced_wgpu::quad uniforms layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            mem::size_of::<Uniforms>() as wgpu::BufferAddress,
                        ),
                    },
                    count: None,
                }],
            });

        Self {
            solid: solid::Pipeline::new(device, format, &constant_layout),
            gradient: gradient::Pipeline::new(device, format, &constant_layout),
            constant_layout,
        }
    }
}

#[derive(Debug)]
pub struct Layer {
    constants: wgpu::BindGroup,
    constants_buffer: wgpu::Buffer,
    solid: solid::Layer,
    gradient: gradient::Layer,
}

impl Layer {
    pub fn new(
        device: &wgpu::Device,
        constant_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let constants_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("iced_wgpu::quad uniforms buffer"),
            size: mem::size_of::<Uniforms>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let constants = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iced_wgpu::quad uniforms bind group"),
            layout: constant_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constants_buffer.as_entire_binding(),
            }],
        });

        Self {
            constants,
            constants_buffer,
            solid: solid::Layer::new(device),
            gradient: gradient::Layer::new(device),
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        quads: &Batch,
        transformation: Transformation,
        scale: f32,
    ) {
        self.update(encoder, belt, transformation, scale);

        if !quads.solids.is_empty() {
            self.solid.prepare(device, encoder, belt, &quads.solids);
        }

        if !quads.gradients.is_empty() {
            self.gradient
                .prepare(device, encoder, belt, &quads.gradients);
        }
    }

    pub fn update(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        transformation: Transformation,
        scale: f32,
    ) {
        let uniforms = Uniforms::new(transformation, scale);
        let bytes = bytemuck::bytes_of(&uniforms);

        belt.write_buffer(
            encoder,
            &self.constants_buffer,
            0,
            (bytes.len() as u64).try_into().expect("Sized uniforms"),
        )
        .copy_from_slice(bytes);
    }
}

/// lume: how many instances a quad with nothing inside is drawn as (see
/// [`Batch::add`]); its `snap` carries the band, from 1, above its first bit.
const HOLLOW_BANDS: u32 = 4;

/// A group of [`Quad`]s rendered together.
#[derive(Default, Debug)]
pub struct Batch {
    /// The solid quads of the [`Layer`].
    solids: Vec<Solid>,

    /// The gradient quads of the [`Layer`].
    gradients: Vec<Gradient>,

    /// The quad order of the [`Layer`].
    order: Order,
}

/// The quad order of a [`Layer`]; stored as a tuple of the quad type & its count.
type Order = Vec<(Kind, usize)>;

impl Batch {
    /// Returns true if there are no quads of any type in [`Quads`].
    pub fn is_empty(&self) -> bool {
        self.solids.is_empty() && self.gradients.is_empty()
    }

    /// Adds a [`Quad`] with the provided `Background` type to the quad [`Layer`].
    pub fn add(&mut self, quad: Quad, background: &Background) {
        let (kind, count) = match background {
            // lume: a quad with nothing inside draws only its border and its
            // shadow, near its edges; the shader gives 0 everywhere else, and
            // blending 0 changes nothing. So it is drawn as four bands around
            // that hole (`HOLLOW_BANDS`, see `solid_vs_main`), and not at all
            // when it has no border and no shadow either: the frame and rim
            // of a card, or a shadow on its own, cost the GPU their edges
            // instead of their whole area.
            Background::Color(color) if color.a == 0.0 => {
                let shadow = quad.shadow_color.components()[3] > 0.0;

                if quad.border_width <= 0.0 && !shadow {
                    return;
                }

                for band in 1..=HOLLOW_BANDS {
                    self.solids.push(Solid {
                        color: color::pack(*color),
                        quad: Quad {
                            snap: quad.snap | (band << 1),
                            ..quad
                        },
                    });
                }

                (Kind::Solid, HOLLOW_BANDS as usize)
            }
            Background::Color(color) => {
                self.solids.push(Solid {
                    color: color::pack(*color),
                    quad,
                });

                (Kind::Solid, 1)
            }
            Background::Gradient(gradient) => {
                self.gradients.push(Gradient {
                    gradient: graphics::gradient::pack(
                        gradient,
                        Rectangle::new(quad.position.into(), quad.size.into()),
                    ),
                    quad,
                });

                (Kind::Gradient, 1)
            }
        };

        match self.order.last_mut() {
            Some((last_kind, last_count)) if kind == *last_kind => {
                *last_count += count;
            }
            _ => {
                self.order.push((kind, count));
            }
        }
    }

    /// lume: counts the quads and what they cover, shadows included (see
    /// [`crate::prof`]).
    pub fn tally(
        &self,
        clip: Rectangle,
        scale: f32,
        solid: &mut crate::prof::Tally,
        gradient: &mut crate::prof::Tally,
        big: &mut Vec<String>,
    ) {
        let covered = |q: &Quad| {
            let blur = q.shadow_blur_radius;
            Rectangle {
                x: q.position[0] + q.shadow_offset[0].min(0.0) - blur,
                y: q.position[1] + q.shadow_offset[1].min(0.0) - blur,
                width: q.size[0] + q.shadow_offset[0].abs() + 2.0 * blur,
                height: q.size[1] + q.shadow_offset[1].abs() + 2.0 * blur,
            }
        };
        let mut note = |kind: &str, q: &Quad, color: Option<color::Packed>| {
            let c = covered(q);
            let area = c.intersection(&clip).map_or(0.0, |r| r.width * r.height * scale * scale);
            if area >= crate::prof::big_quad() {
                big.push(format!(
                    "{kind} {:.0},{:.0} {:.0}x{:.0} shadow {:.0} {:.3}Mpx color {:?} border {:.1}",
                    q.position[0], q.position[1], q.size[0], q.size[1],
                    q.shadow_blur_radius, area / 1e6, color.map(|c| c.components()), q.border_width,
                ));
            }
        };
        for s in &self.solids {
            match s.quad.snap >> 1 {
                0 => {
                    solid.add(covered(&s.quad), clip, scale);
                    note("solid", &s.quad, Some(s.color));
                }
                1 => {
                    // The bands, once: the area less the hole (roughly).
                    let q = &s.quad;
                    let inset = q.border_radius.iter().copied().fold(0.0, f32::max)
                        .max(q.border_width + 0.5 / scale) + 1.0 / scale;
                    let hole = Rectangle {
                        x: q.position[0] + inset,
                        y: q.position[1] + inset,
                        width: (q.size[0] - 2.0 * inset).max(0.0),
                        height: (q.size[1] - 2.0 * inset).max(0.0),
                    };
                    let area = |r: Rectangle| r.intersection(&clip).map_or(0.0, |r| f64::from(r.width * r.height * scale * scale));
                    solid.count += 1;
                    solid.pixels += (area(covered(q)) - area(hole)).max(0.0);
                    note("hollow", q, Some(s.color));
                }
                _ => {}
            }
        }
        for g in &self.gradients {
            gradient.add(covered(&g.quad), clip, scale);
            note("gradient", &g.quad, None);
        }
    }

    pub fn clear(&mut self) {
        self.solids.clear();
        self.gradients.clear();
        self.order.clear();
    }

    /// Feeds everything that decides how the [`Batch`] looks to `hasher`.
    pub fn hash(&self, hasher: &mut impl std::hash::Hasher) {
        hasher.write(bytemuck::cast_slice(&self.solids));
        hasher.write(bytemuck::cast_slice(&self.gradients));

        for (kind, count) in &self.order {
            hasher.write_u8(matches!(kind, Kind::Gradient) as u8);
            hasher.write_usize(*count);
        }
    }

    pub fn append(&mut self, batch: &mut Batch) {
        self.solids.append(&mut batch.solids);
        self.gradients.append(&mut batch.gradients);
        self.order.append(&mut batch.order);
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
/// The kind of a quad.
enum Kind {
    /// A solid quad
    Solid,
    /// A gradient quad
    Gradient,
}

fn color_target_state(
    format: wgpu::TextureFormat,
) -> [Option<wgpu::ColorTargetState>; 1] {
    [Some(wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })]
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
struct Uniforms {
    transform: [f32; 16],
    scale: f32,
    // Uniforms must be aligned to their largest member,
    // this uses a mat4x4<f32> which aligns to 16, so align to that
    _padding: [f32; 3],
}

impl Uniforms {
    fn new(transformation: Transformation, scale: f32) -> Uniforms {
        Self {
            transform: *transformation.as_ref(),
            scale,
            _padding: [0.0; 3],
        }
    }
}

impl Default for Uniforms {
    fn default() -> Self {
        Self {
            transform: *Transformation::IDENTITY.as_ref(),
            scale: 1.0,
            _padding: [0.0; 3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_quad_instances_start_small_and_grow_by_doubling() {
        assert_eq!(INITIAL_INSTANCES, 32);

        let solid_initial =
            (mem::size_of::<Solid>() * INITIAL_INSTANCES).next_power_of_two();
        let gradient_initial = (mem::size_of::<Gradient>() * INITIAL_INSTANCES)
            .next_power_of_two();

        // 32 instances = 4 KiB solid + 8 KiB gradient (12 KiB vs 768 KiB at 2000).
        assert_eq!(solid_initial, 4 * 1024);
        assert_eq!(gradient_initial, 8 * 1024);

        // Buffer::resize doubles when crossing the initial byte capacity.
        let capacity = solid_initial / mem::size_of::<Solid>();
        let solid_grown = (mem::size_of::<Solid>() * (capacity + 1))
            .next_power_of_two();
        assert_eq!(solid_grown, solid_initial * 2);
    }
}

#[cfg(test)]
mod shader_tests {
    /// Parses and validates `source` as wgpu would when making the pipeline.
    fn validate(source: &str) {
        use wgpu::naga;

        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        let _ = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    }

    #[test]
    fn the_solid_shader_is_valid() {
        validate(concat!(
            include_str!("shader/quad.wgsl"),
            "\n",
            include_str!("shader/vertex.wgsl"),
            "\n",
            include_str!("shader/quad/solid.wgsl"),
            "\n",
            include_str!("shader/color.wgsl"),
            "\n",
            include_str!("shader/color/linear_rgb.wgsl")
        ));
    }

    #[test]
    fn the_gradient_shaders_are_valid() {
        validate(concat!(
            include_str!("shader/quad.wgsl"),
            "\n",
            include_str!("shader/vertex.wgsl"),
            "\n",
            include_str!("shader/quad/gradient.wgsl"),
            "\n",
            include_str!("shader/color.wgsl"),
            "\n",
            include_str!("shader/color/linear_rgb.wgsl")
        ));
        validate(concat!(
            include_str!("shader/triangle.wgsl"),
            "\n",
            include_str!("shader/triangle/gradient.wgsl"),
            "\n",
            include_str!("shader/color.wgsl"),
            "\n",
            include_str!("shader/color/linear_rgb.wgsl")
        ));
    }
}

#[cfg(test)]
mod hollow_tests {
    use super::*;
    use crate::core::Color;

    fn quad(border_width: f32, shadow: Color) -> Quad {
        Quad {
            position: [10.0, 20.0],
            size: [300.0, 200.0],
            border_color: color::pack(Color::WHITE),
            border_radius: [12.0; 4],
            border_width,
            shadow_color: color::pack(shadow),
            shadow_offset: [0.0, 4.0],
            shadow_blur_radius: 16.0,
            snap: 1,
        }
    }

    #[test]
    fn a_quad_with_nothing_inside_is_drawn_as_four_bands() {
        let mut batch = Batch::default();
        batch.add(quad(1.0, Color::TRANSPARENT), &Background::Color(Color::TRANSPARENT));
        batch.add(quad(0.0, Color::BLACK), &Background::Color(Color::TRANSPARENT));

        assert_eq!(batch.solids.len(), 8);
        assert_eq!(
            batch.solids.iter().map(|s| s.quad.snap).collect::<Vec<_>>(),
            [3, 5, 7, 9, 3, 5, 7, 9],
            "the snap bit stays, the band is above it"
        );
        assert!(matches!(batch.order.as_slice(), [(Kind::Solid, 8)]));
    }

    #[test]
    fn a_quad_that_draws_nothing_is_left_out_and_others_stay_whole() {
        let mut batch = Batch::default();
        batch.add(quad(0.0, Color::TRANSPARENT), &Background::Color(Color::TRANSPARENT));
        assert!(batch.is_empty());

        batch.add(quad(1.0, Color::BLACK), &Background::Color(Color::from_rgba(0.1, 0.2, 0.3, 0.5)));
        batch.add(quad(0.0, Color::TRANSPARENT), &Background::Color(Color::WHITE));
        assert_eq!(batch.solids.iter().map(|s| s.quad.snap).collect::<Vec<_>>(), [1, 1]);
        assert!(matches!(batch.order.as_slice(), [(Kind::Solid, 2)]));
    }
}
