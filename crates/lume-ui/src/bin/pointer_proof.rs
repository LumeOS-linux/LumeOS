//! Measured with, never merged: four targets in a window and, asked with
//! `layer`, in a layer surface, saying on stdout what each hears. Areas act on
//! the press, buttons on the release.

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, KeyboardInteractivity, Layer, get_layer_surface};
use cosmic::iced::{Length, Limits, Size, window};
use cosmic::{Application, Element};

const SIZE: Size = Size::new(800.0, 400.0);

#[derive(Debug, Clone, Copy)]
struct Heard(&'static str, &'static str);

struct Proof {
    core: Core,
}

impl Application for Proof {
    type Executor = cosmic::executor::Default;
    type Flags = bool;
    type Message = Heard;
    const APP_ID: &'static str = "org.lumeos.PointerProof";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, layer: bool) -> (Self, Task<Heard>) {
        core.window.content_container = false;
        core.window.show_headerbar = false;
        let task = if layer {
            get_layer_surface(SctkLayerSurfaceSettings {
                id: window::Id::unique(),
                layer: Layer::Overlay,
                keyboard_interactivity: KeyboardInteractivity::None,
                anchor: Anchor::TOP | Anchor::LEFT,
                margin: IcedMargin { top: 100, left: 100, ..Default::default() },
                namespace: "pointer-proof".to_string(),
                size: Some((Some(SIZE.width as u32), Some(SIZE.height as u32))),
                size_limits: Limits::NONE.min_width(1.0).min_height(1.0),
                ..Default::default()
            })
        } else {
            Task::none()
        };
        (Self { core }, task)
    }

    fn update(&mut self, Heard(what, name): Heard) -> Task<Heard> {
        println!("{what} {name}");
        Task::none()
    }

    fn view(&self) -> Element<'_, Heard> {
        let face = || cosmic::widget::Space::new().width(400.0).height(200.0);
        let area = |name| Element::from(cosmic::widget::mouse_area(face()).on_press(Heard("press", name)).on_enter(Heard("in", name)));
        let button = |name| Element::from(cosmic::widget::button::custom(face()).padding(0).on_press(Heard("press", name)));
        let row = |of: [Element<'static, Heard>; 2]| Element::from(cosmic::widget::row::with_children(of).width(Length::Shrink));
        cosmic::widget::column::with_children([row([area("A"), area("B")]), row([button("C"), button("D")])]).into()
    }

    fn view_window(&self, _: window::Id) -> Element<'_, Heard> {
        self.view()
    }
}

fn main() -> cosmic::iced::Result {
    let layer = std::env::args().nth(1).as_deref() == Some("layer");
    let settings = Settings::default().size(SIZE).no_main_window(layer).exit_on_close(!layer);
    cosmic::app::run::<Proof>(settings, layer)
}
