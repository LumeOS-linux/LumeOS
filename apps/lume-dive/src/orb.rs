// SPDX-License-Identifier: GPL-3.0-or-later
//! Razor-sharp subpixel-antialiased SVG icons (rendered via `resvg`/`tiny_skia` at native
//! HiDPI scale, identical to `lume-bar`) + smooth antialiased voice waveform canvas.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path};
use cosmic::iced::{Color, Point, Rectangle, Size, mouse};
use cosmic::widget::svg;

/// Crisp Lucide-style 24×24 SVG icons with `currentColor`/white strokes (tinted cleanly via `svg::Style`).
#[derive(Debug, Clone, Copy)]
pub enum PillIconKind {
    Grip,
    Mic,
    Stop,
    Settings,
    Close,
    OrbIdle,
    OrbLive,
    OrbDeep,
}

const GRIP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor">
  <circle cx="9" cy="6" r="1.6"/>
  <circle cx="15" cy="6" r="1.6"/>
  <circle cx="9" cy="12" r="1.6"/>
  <circle cx="15" cy="12" r="1.6"/>
  <circle cx="9" cy="18" r="1.6"/>
  <circle cx="15" cy="18" r="1.6"/>
</svg>"##;

const MIC_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
  <rect x="9" y="2" width="6" height="11" rx="3"/>
  <path d="M5 10a7 7 0 0 0 14 0"/>
  <line x1="12" y1="19" x2="12" y2="22"/>
  <line x1="9" y1="22" x2="15" y2="22"/>
</svg>"##;

const STOP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor">
  <rect x="6" y="6" width="12" height="12" rx="2.6"/>
</svg>"##;

const SETTINGS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
  <line x1="4" y1="8" x2="20" y2="8"/>
  <line x1="4" y1="16" x2="20" y2="16"/>
  <circle cx="9" cy="8" r="2.5" fill="currentColor"/>
  <circle cx="15" cy="16" r="2.5" fill="currentColor"/>
</svg>"##;

const CLOSE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">
  <line x1="6" y1="6" x2="18" y2="18"/>
  <line x1="18" y1="6" x2="6" y2="18"/>
</svg>"##;

const ORB_IDLE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
  <defs>
    <radialGradient id="g" cx="38%" cy="34%" r="65%">
      <stop offset="0%" stop-color="#9BE7FF"/>
      <stop offset="55%" stop-color="#29A3FF"/>
      <stop offset="100%" stop-color="#0B62E8"/>
    </radialGradient>
    <radialGradient id="h" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#38BDF8" stop-opacity="0.45"/>
      <stop offset="100%" stop-color="#38BDF8" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <circle cx="12" cy="12" r="11" fill="url(#h)"/>
  <circle cx="12" cy="12" r="6.2" fill="url(#g)"/>
</svg>"##;

const ORB_LIVE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
  <defs>
    <radialGradient id="g" cx="36%" cy="32%" r="65%">
      <stop offset="0%" stop-color="#CCF2FF"/>
      <stop offset="50%" stop-color="#0EA5FF"/>
      <stop offset="100%" stop-color="#0052E0"/>
    </radialGradient>
    <radialGradient id="h" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#0EA5FF" stop-opacity="0.72"/>
      <stop offset="100%" stop-color="#0EA5FF" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <circle cx="12" cy="12" r="11.5" fill="url(#h)"/>
  <circle cx="12" cy="12" r="6.6" fill="url(#g)"/>
</svg>"##;

const ORB_DEEP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
  <defs>
    <radialGradient id="g" cx="36%" cy="32%" r="65%">
      <stop offset="0%" stop-color="#E0D4FF"/>
      <stop offset="52%" stop-color="#8B5CF6"/>
      <stop offset="100%" stop-color="#4F46E5"/>
    </radialGradient>
    <radialGradient id="h" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#8B5CF6" stop-opacity="0.72"/>
      <stop offset="100%" stop-color="#8B5CF6" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <circle cx="12" cy="12" r="11.5" fill="url(#h)"/>
  <circle cx="12" cy="12" r="6.6" fill="url(#g)"/>
</svg>"##;

pub fn svg_handle(kind: PillIconKind) -> svg::Handle {
    static GRIP: OnceLock<svg::Handle> = OnceLock::new();
    static MIC: OnceLock<svg::Handle> = OnceLock::new();
    static STOP: OnceLock<svg::Handle> = OnceLock::new();
    static SETTINGS: OnceLock<svg::Handle> = OnceLock::new();
    static CLOSE: OnceLock<svg::Handle> = OnceLock::new();
    static ORB_IDLE: OnceLock<svg::Handle> = OnceLock::new();
    static ORB_LIVE: OnceLock<svg::Handle> = OnceLock::new();
    static ORB_DEEP: OnceLock<svg::Handle> = OnceLock::new();

    match kind {
        PillIconKind::Grip => GRIP.get_or_init(|| svg::Handle::from_memory(GRIP_SVG)).clone(),
        PillIconKind::Mic => MIC.get_or_init(|| svg::Handle::from_memory(MIC_SVG)).clone(),
        PillIconKind::Stop => STOP.get_or_init(|| svg::Handle::from_memory(STOP_SVG)).clone(),
        PillIconKind::Settings => SETTINGS
            .get_or_init(|| svg::Handle::from_memory(SETTINGS_SVG))
            .clone(),
        PillIconKind::Close => CLOSE.get_or_init(|| svg::Handle::from_memory(CLOSE_SVG)).clone(),
        PillIconKind::OrbIdle => ORB_IDLE
            .get_or_init(|| svg::Handle::from_memory(ORB_IDLE_SVG))
            .clone(),
        PillIconKind::OrbLive => ORB_LIVE
            .get_or_init(|| svg::Handle::from_memory(ORB_LIVE_SVG))
            .clone(),
        PillIconKind::OrbDeep => ORB_DEEP
            .get_or_init(|| svg::Handle::from_memory(ORB_DEEP_SVG))
            .clone(),
    }
}

/// Minimalist 4-bar rounded voice equalizer waveform (22×16).
pub struct VoiceWave {
    pub phase: f32,
    pub level: f32,
}

impl<Msg> canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for VoiceWave {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let bar_w = 2.5;
        let gap = 3.0;
        let total_w = bar_w * 4.0 + gap * 3.0;
        let start_x = (bounds.width - total_w) * 0.5;
        let cy = bounds.height * 0.5;
        let energy = (self.level * 1.4).clamp(0.18, 1.0);

        for i in 0..4 {
            let offset = i as f32 * 1.15;
            let wave = ((self.phase * TAU * 1.6 + offset).sin() * 0.5 + 0.5) * energy;
            let h = (3.5 + wave * (bounds.height - 4.5)).clamp(3.5, bounds.height - 2.0);
            let x = start_x + i as f32 * (bar_w + gap);
            let rect = Path::rounded_rectangle(
                Point::new(x, cy - h * 0.5),
                Size::new(bar_w, h),
                1.25.into(),
            );
            frame.fill(&rect, Color::from_rgba(0.32, 0.78, 1.0, 0.94));
        }

        vec![frame.into_geometry()]
    }
}
