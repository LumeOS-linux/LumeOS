//! How much room there is for the window on the screen it is on: all of it but
//! the bar, and the capsules that come over the phone.

use cosmic::iced::Size;
use lume_wm::{LumeCompBackend, WmLayerGeometry, WmOutput, WmState, lume_comp};

use crate::view::{BAR_GAP, BAR_H};

/// The namespace of the shell's bar.
const BAR: &str = "lume_bar";
/// Between the window and what is around it.
const EDGE: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    /// What the window may have.
    pub size: Size,
    /// From the window's corner that stays to the ends of the screen: to the right, and down.
    from: Size,
    pub scale: f32,
}

impl Room {
    #[cfg(test)]
    pub fn new(size: Size, from: Size, scale: f32) -> Room {
        Room { size, from, scale }
    }

    /// What it may have where it is: a window that is sized grows to the right and down.
    pub fn where_it_is(&self) -> Size {
        Size::new(self.from.width.min(self.size.width), self.from.height.min(self.size.height))
    }
}

pub async fn here() -> Option<Room> {
    let state = LumeCompBackend::new().snapshot().await;
    let state = state.map_err(|e| log::info!("the compositor does not say where the window is: {e}")).ok()?;
    let bar = lume_comp::layer_geometry(BAR).await.ok();
    room(&state, bar.as_ref(), std::process::id())
}

fn room(state: &WmState, bar: Option<&WmLayerGeometry>, pid: u32) -> Option<Room> {
    let window = state.windows.iter().find(|w| w.pid == pid && w.app_id == crate::APP_ID)?;
    let output: &WmOutput = state.outputs.iter().find(|o| o.name == window.output)?;
    let (width, height) = output.logical_size();
    let (width, height) = (width as f32, height as f32);
    // One that is on this screen's top, or on another's, as high.
    let bar = bar.filter(|bar| bar.y == 0).map_or(0.0, |bar| bar.height as f32);
    let capsules = 2.0 * BAR_GAP + if crate::nevoa::on() { crate::nevoa::bar_h() } else { BAR_H };
    let size = Size::new(width - 2.0 * EDGE, height - bar - capsules - EDGE);
    Some(Room {
        size: Size::new(size.width.max(1.0), size.height.max(1.0)),
        from: Size::new(
            (output.x as f32 + width - window.x as f32 - EDGE).max(1.0),
            (output.y as f32 + height - window.y as f32 - EDGE).max(1.0),
        ),
        scale: if output.scale.is_finite() && output.scale > 0.0 { output.scale as f32 } else { 1.0 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_wm::WmWindow;

    #[test]
    fn it_is_the_room_of_the_screen_the_window_is_on() {
        let output = |name: &str, y, width, height, scale| WmOutput {
            name: name.into(), x: if y == 0 { 1920 } else { 0 }, y, width, height, scale, ..WmOutput::default()
        };
        let window = |pid, output: &str, y| WmWindow {
            pid, x: 3360, y, output: output.into(), app_id: crate::APP_ID.into(), ..WmWindow::default()
        };
        let state = WmState {
            outputs: vec![output("eDP-1", 46, 1920, 1200, 1.0), output("HDMI-A-1", 0, 3840, 2160, 4.0 / 3.0)],
            windows: vec![window(7, "HDMI-A-1", 237), window(8, "eDP-1", 146)],
            ..WmState::default()
        };
        let bar = WmLayerGeometry { height: 38, ..WmLayerGeometry::default() };
        let large = room(&state, Some(&bar), 7).unwrap();
        assert_eq!(large.size.width, 2864.0);
        assert!((1500.0..1530.0).contains(&large.size.height), "{large:?}");
        assert!((large.scale - 4.0 / 3.0).abs() < 0.001);
        assert_eq!(large.where_it_is().height, 1620.0 - 237.0 - EDGE);
        // Half of it is to its left.
        assert_eq!(large.where_it_is().width, 2880.0 - 1440.0 - EDGE);
        let small = room(&state, Some(&bar), 8).unwrap();
        assert!((1080.0..1110.0).contains(&small.size.height) && small.scale == 1.0, "{small:?}");
        // The screen begins at 46.
        assert_eq!(small.where_it_is().height, 1100.0 - EDGE);
        assert_eq!(room(&state, Some(&bar), 9), None);
    }
}
