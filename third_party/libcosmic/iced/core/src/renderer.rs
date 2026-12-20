//! Write your own renderer.
#[cfg(debug_assertions)]
mod null;

use crate::image;
use crate::{
    Background, Border, Color, Font, Pixels, Rectangle, Shadow, Size,
    Transformation, Vector,
};

/// A component that can be used by widgets to draw themselves on a screen.
pub trait Renderer {
    /// Starts recording a new layer.
    fn start_layer(&mut self, bounds: Rectangle);

    /// Ends recording a new layer.
    ///
    /// The new layer will clip its contents to the provided `bounds`.
    fn end_layer(&mut self);

    /// Draws the primitives recorded in the given closure in a new layer.
    ///
    /// The layer will clip its contents to the provided `bounds`.
    fn with_layer(&mut self, bounds: Rectangle, f: impl FnOnce(&mut Self)) {
        self.start_layer(bounds);
        f(self);
        self.end_layer();
    }

    /// Starts recording with a new [`Transformation`].
    fn start_transformation(&mut self, transformation: Transformation);

    /// Ends recording a new layer.
    ///
    /// The new layer will clip its contents to the provided `bounds`.
    fn end_transformation(&mut self);

    /// Applies a [`Transformation`] to the primitives recorded in the given closure.
    fn with_transformation(
        &mut self,
        transformation: Transformation,
        f: impl FnOnce(&mut Self),
    ) {
        self.start_transformation(transformation);
        f(self);
        self.end_transformation();
    }

    /// Applies a translation to the primitives recorded in the given closure.
    fn with_translation(
        &mut self,
        translation: Vector,
        f: impl FnOnce(&mut Self),
    ) {
        self.with_transformation(
            Transformation::translate(translation.x, translation.y),
            f,
        );
    }

    /// Fills a [`Quad`] with the provided [`Background`].
    /// lume: starts drawing with every alpha multiplied by `opacity` (a
    /// group fade). Renderers without it draw at full opacity.
    fn start_opacity(&mut self, _opacity: f32) {}

    /// lume: ends the last [`Renderer::start_opacity`].
    fn end_opacity(&mut self) {}

    /// lume: the factor every alpha drawn now is multiplied by, from the
    /// [`Renderer::start_opacity`] in force (1 with none, and on renderers
    /// without it).
    fn opacity(&self) -> f32 {
        1.0
    }

    /// lume: the [`Transformation`] from the window's logical pixels that
    /// what is drawn now goes through: every [`Renderer::start_transformation`]
    /// in force (the identity with none, and on renderers without them).
    fn transformation(&self) -> Transformation {
        Transformation::IDENTITY
    }

    /// lume: draws `f` with every alpha multiplied by `opacity`, to fade a
    /// whole group of widgets in or out.
    fn with_opacity(&mut self, opacity: f32, f: impl FnOnce(&mut Self)) {
        self.start_opacity(opacity);
        f(self);
        self.end_opacity();
    }

    /// lume: whether what is drawn until [`Renderer::end_motion`] is on its
    /// way somewhere: then it goes where it is told, between pixels too.
    ///
    /// At rest an image and the edges of a [`Quad`] are moved to the nearest
    /// pixel, to be sharp. On the way each of them would round on its own and
    /// step at another moment than the one next to it: the whole trembles.
    ///
    /// Where nothing is said, what is drawn larger or smaller than it is laid
    /// out is taken to be on its way. The innermost word counts.
    fn start_motion(&mut self, _moving: bool) {}

    /// lume: ends the last [`Renderer::start_motion`].
    fn end_motion(&mut self) {}

    /// lume: draws `f` as something on its way, or at rest.
    fn with_motion(&mut self, moving: bool, f: impl FnOnce(&mut Self)) {
        self.start_motion(moving);
        f(self);
        self.end_motion();
    }

    fn fill_quad(&mut self, quad: Quad, background: impl Into<Background>);

    /// Resets the [`Renderer`] to start drawing in the `new_bounds` from scratch.
    fn reset(&mut self, new_bounds: Rectangle);

    /// Creates an [`image::Allocation`] for the given [`image::Handle`] and calls the given callback with it.
    fn allocate_image(
        &mut self,
        handle: &image::Handle,
        callback: impl FnOnce(Result<image::Allocation, image::Error>)
        + Send
        + 'static,
    );

    /// Evicts the given [`image::Id`]s from the renderer cache.
    fn evict_images(&mut self, _ids: &[image::Id]) {}
}

/// A polygon with four sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    /// The bounds of the [`Quad`].
    pub bounds: Rectangle,

    /// The [`Border`] of the [`Quad`]. The border is drawn on the inside of the [`Quad`].
    pub border: Border,

    /// The [`Shadow`] of the [`Quad`].
    pub shadow: Shadow,

    /// Whether the [`Quad`] should be snapped to the pixel grid.
    pub snap: bool,
}

impl Default for Quad {
    fn default() -> Self {
        Self {
            bounds: Rectangle::with_size(Size::ZERO),
            border: Border::default(),
            shadow: Shadow::default(),
            snap: cfg!(feature = "crisp"),
        }
    }
}

/// The styling attributes of a [`Renderer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// The color to apply to symbolic icons.
    pub icon_color: Color,
    /// The text color
    pub text_color: Color,
    /// The scale factor
    pub scale_factor: f64,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            icon_color: Color::BLACK,
            text_color: Color::BLACK,
            scale_factor: 1.0,
        }
    }
}

/// A headless renderer is a renderer that can render offscreen without
/// a window nor a compositor.
pub trait Headless {
    /// Creates a new [`Headless`] renderer;
    fn new(
        default_font: Font,
        default_text_size: Pixels,
        backend: Option<&str>,
    ) -> impl Future<Output = Option<Self>>
    where
        Self: Sized;

    /// Returns the unique name of the renderer.
    ///
    /// This name may be used by testing libraries to uniquely identify
    /// snapshots.
    fn name(&self) -> String;

    /// Draws offscreen into a screenshot, returning a collection of
    /// bytes representing the rendered pixels in RGBA order.
    fn screenshot(
        &mut self,
        size: Size<u32>,
        scale_factor: f32,
        background_color: Color,
    ) -> Vec<u8>;
}
