//! The Display popover (BrightnessPopover.qml): per display, a brightness
//! slider, contrast on the DDC/CI monitors that have it and, with "Extra
//! Dimming" on, the software dimming below the hardware's minimum
//! (lume_shell_core::dim); a link to the settings. A display with no
//! control of its own shows only the dimming one.
//!
//! And shell.qml's `dim` IPC, for scripts and keys (the backlight at its
//! floor, the screen keeps going down): `lume-bar msg dim set <output> <pct>`,
//! `dim step <output> <pct>` (negative goes darker), `dim reset`. `<output>`
//! is a connector (`eDP-1`) or `all`; 100 is no dimming.

use std::collections::BTreeMap;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, container, text};
use lume_settings_core::store::{self, Store};
use lume_shell_core::{brightness, dim, shell};
use lume_ui::shell::switch;
use lume_ui::text::Style;

use super::kit::{self, PAD};
use super::{Cx, Screen, Shared, Surface, run};

/// settings.json: the dimming sliders are offered (on by default).
const EXTRA_DIMMING: &str = "extra_dimming";
/// BrightnessPopover.qml sliderGap, and the air after a display.
const SLIDER_GAP: f32 = 4.0;
const DISPLAY_GAP: f32 = 18.0;

/// What a slider sets, on the display its [`Row`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    Brightness,
    Contrast,
    Dim,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// The displays, and whether Extra Dimming is on.
    Outputs(Vec<brightness::Output>, bool),
    /// The row's key, what it sets, to where.
    Drag(String, Knob, f32),
    Release,
    ExtraDimming(bool),
    OpenSettings,
    /// `lume-bar msg dim ...`.
    Dim(DimCmd),
}

/// shell.qml's `dim` IPC, levels already 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub enum DimCmd {
    Set(String, f32),
    Step(String, f32),
    Reset,
}

/// `set <output> <pct>`, `step <output> <pct>`, `reset`.
fn dim_command(arg: &str) -> Option<DimCmd> {
    let words: Vec<&str> = arg.split_whitespace().collect();
    let pct = |w: &str| w.trim_end_matches('%').parse::<f32>().ok().filter(|p| p.is_finite()).map(|p| p / 100.0);
    match words.as_slice() {
        ["reset"] => Some(DimCmd::Reset),
        ["set", output, p] => Some(DimCmd::Set(output.to_string(), pct(p)?)),
        ["step", output, p] => Some(DimCmd::Step(output.to_string(), pct(p)?)),
        _ => None,
    }
}

#[derive(Default)]
pub struct Display {
    outputs: Vec<brightness::Output>,
    /// The displays have answered once.
    read: bool,
    extra: bool,
    drag: Option<(String, Knob, f32)>,
}

/// A display's sliders: the values there are.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The output's id, or the connector of one with no control of its own.
    key: String,
    name: String,
    connector: String,
    brightness: Option<f32>,
    contrast: Option<f32>,
    dim: Option<f32>,
}

/// The displays shown: those with a hardware control, then the ones only
/// the dimming reaches. `dims` is empty while it is off or not there;
/// `name` gives a connector's monitor name.
fn rows(outputs: &[brightness::Output], dims: &BTreeMap<String, f32>, name: impl Fn(&str) -> String) -> Vec<Row> {
    let mut rows: Vec<Row> = outputs
        .iter()
        .map(|o| Row {
            key: o.id.clone(),
            name: o.name.clone(),
            connector: o.connector.clone(),
            brightness: Some(o.value),
            contrast: o.contrast,
            dim: dims.get(&o.connector).copied(),
        })
        .collect();
    rows.extend(dims.iter().filter(|(c, _)| !outputs.iter().any(|o| o.connector == **c)).map(|(c, v)| Row {
        key: c.clone(),
        name: name(c),
        connector: c.clone(),
        brightness: None,
        contrast: None,
        dim: Some(*v),
    }));
    rows
}

impl Display {
    fn rows(&self, shared: &Shared) -> Vec<Row> {
        let dims = &shared.sv.dim;
        let none = BTreeMap::new();
        rows(&self.outputs, if self.extra && dims.supported { &dims.levels } else { &none }, |c| {
            let model = shared.sv.hypr.monitors.iter().find(|m| m.name == c).map(|m| m.model.clone());
            model.filter(|m| !m.is_empty()).unwrap_or_else(|| c.to_string())
        })
    }
}

impl Surface for Display {
    const NAMESPACE: &'static str = "lume_brightness_popover";
    type Msg = Msg;
    const WIDTH: f32 = 290.0;
    const SERVICES: &'static [&'static str] = &["dim", "hypr"];

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        cosmic::task::future(async {
            let extra = tokio::task::spawn_blocking(|| Store::open(store::default_path()).bool(EXTRA_DIMMING, true));
            let outputs = brightness::outputs().await;
            Msg::Outputs(outputs, extra.await.unwrap_or(true))
        })
    }

    /// The displays are preloaded at boot and refreshed silently on open so
    /// cached sliders show immediately without a "Reading displays…" stall.
    fn on_open(&mut self, _: &Shared, _: &Screen) -> Task<Msg> {
        self.drag = None;
        cosmic::task::future(async {
            // The settings file is read off the interface's thread too.
            let extra = tokio::task::spawn_blocking(|| Store::open(store::default_path()).bool(EXTRA_DIMMING, true));
            let outputs = brightness::outputs().await;
            Msg::Outputs(outputs, extra.await.unwrap_or(true))
        })
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Outputs(mut new, extra) => {
                self.extra = extra;
                // A slider in hand keeps where it was taken to.
                if let Some((key, knob, v)) = &self.drag
                    && let Some(o) = new.iter_mut().find(|o| o.id == *key)
                {
                    put(o, *knob, *v);
                }
                self.outputs = new;
                self.read = true;
                cx.remeasure();
            }
            // Live, all of them: the writers keep only the newest value of a
            // monitor while it is busy with the one before.
            Msg::Drag(key, knob, v) => {
                self.drag = Some((key.clone(), knob, v));
                let output = self.outputs.iter_mut().find(|o| o.id == key);
                if knob == Knob::Dim {
                    // The service keeps and stores it (dim.json).
                    dim::set(output.map_or(key.as_str(), |o| o.connector.as_str()), v);
                } else if let Some(o) = output {
                    put(o, knob, v);
                    let o = o.clone();
                    return run(async move {
                        match knob {
                            Knob::Contrast => brightness::set_contrast(&o, v).await,
                            _ => brightness::set(&o, v).await,
                        }
                    });
                }
            }
            Msg::Release => self.drag = None,
            Msg::ExtraDimming(on) => {
                self.extra = on;
                // Off = back to the hardware's range.
                if !on {
                    dim::reset();
                }
                cx.remeasure();
                if !lume_shell_core::observer::on() {
                    return run(async move {
                        let saved = tokio::task::spawn_blocking(move || {
                            Store::open(store::default_path()).set(EXTRA_DIMMING, on.into())
                        });
                        if let Ok(Err(e)) = saved.await {
                            log::warn!("display: {EXTRA_DIMMING} not saved: {e}");
                        }
                    });
                }
            }
            Msg::OpenSettings => {
                cx.close();
                shell::open_settings("displays");
            }
            Msg::Dim(cmd) => match cmd {
                DimCmd::Set(output, v) => dim::set(&output, v),
                DimCmd::Step(output, d) => dim::step(&output, d),
                DimCmd::Reset => dim::reset(),
            },
        }
        Task::none()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        (verb == "dim").then(|| dim_command(arg)).flatten().map(Msg::Dim)
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let mut col: Vec<Element<'static, Msg>> = Vec::new();
        // The new look's head and rule have its measures; the rest is the kit's.
        let nevoa = kit::nevoa();
        col.push(if nevoa {
            kit::head(look, "Display", None)
        } else {
            container(kit::title("Display", look.fg)).padding([0, PAD as u16]).height(20).into()
        });
        col.push(kit::gap(8.0));
        if shared.sv.dim.supported {
            let label = text("Extra Dimming")
                .size(Style::Body.size())
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill);
            let on = switch::switch(self.extra, Msg::ExtraDimming, *look).compact().animated(shared.animations);
            col.push(
                container(widget::row::with_children(vec![label.into(), on.view()]).align_y(Alignment::Center))
                    .padding([0, PAD as u16])
                    .height(32)
                    .align_y(Alignment::Center)
                    .into(),
            );
            col.push(kit::gap(10.0));
        }
        let rows = self.rows(shared);
        if !self.read && self.outputs.is_empty() {
            col.push(
                container(text("Reading displays…").size(Style::Callout.size()).class(cosmic::style::Text::Color(look.fg_subtle)))
                    .padding([0, PAD as u16])
                    .height(40)
                    .align_y(Alignment::Center)
                    .into(),
            );
        } else if rows.is_empty() && nevoa {
            col.push(kit::note(look, "Brightness can’t be adjusted here".into()));
        } else if rows.is_empty() {
            col.push(kit::gap(40.0));
        } else {
            let named = rows.len() > 1;
            for row in &rows {
                if named {
                    col.push(
                        container(
                            text(row.name.to_uppercase())
                                .size(Style::Subheadline.size())
                                .font(cosmic::font::bold())
                                .class(cosmic::style::Text::Color(look.fg)),
                        )
                        .padding([0, PAD as u16])
                        .height(14)
                        .into(),
                    );
                    col.push(kit::gap(SLIDER_GAP));
                }
                let sliders = [
                    (Knob::Brightness, row.brightness, "sun_min", "sun"),
                    (Knob::Contrast, row.contrast, "sun_half_min", "sun_half"),
                    (Knob::Dim, row.dim, "extra_dim_min", "extra_dim"),
                ];
                let mut first = true;
                for (knob, value, low, high) in sliders {
                    let Some(value) = value else { continue };
                    if !std::mem::take(&mut first) {
                        col.push(kit::gap(SLIDER_GAP));
                    }
                    let value = match &self.drag {
                        Some((k, n, v)) if *k == row.key && *n == knob => *v,
                        _ => value,
                    };
                    let key = row.key.clone();
                    col.push(kit::slider_ends(
                        look,
                        value,
                        low,
                        high,
                        move |v| Msg::Drag(key.clone(), knob, v),
                        Msg::Release,
                    ));
                }
                col.push(kit::gap(DISPLAY_GAP));
            }
        }
        if nevoa {
            col.push(kit::rule(look));
        } else {
            col.push(kit::divider(look));
            col.push(kit::gap(4.0));
        }
        col.push(kit::row_item(look, None, "Displays Settings…".into(), false, true, Msg::OpenSettings));
        kit::column(col)
    }
}

fn put(o: &mut brightness::Output, knob: Knob, v: f32) {
    match knob {
        Knob::Brightness => o.value = v,
        Knob::Contrast => o.contrast = Some(v),
        Knob::Dim => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dim_ipc_reads_as_shell_qml_did() {
        assert_eq!(dim_command("set eDP-1 40"), Some(DimCmd::Set("eDP-1".into(), 0.4)));
        assert_eq!(dim_command("step all -10"), Some(DimCmd::Step("all".into(), -0.1)));
        assert_eq!(dim_command("step  HDMI-A-1  5%"), Some(DimCmd::Step("HDMI-A-1".into(), 0.05)));
        assert_eq!(dim_command("reset"), Some(DimCmd::Reset));
        for bad in ["", "set eDP-1", "set eDP-1 x", "step all NaN", "status", "reset now"] {
            assert_eq!(dim_command(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_display_with_no_control_shows_only_while_it_can_be_dimmed() {
        let name = |c: &str| format!("model of {c}");
        assert!(rows(&[], &BTreeMap::new(), name).is_empty());
        let dims = BTreeMap::from([("DP-2".to_string(), 0.4)]);
        let got = rows(&[], &dims, name);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].name.as_str(), got[0].brightness, got[0].contrast, got[0].dim), ("model of DP-2", None, None, Some(0.4)));
    }
}
