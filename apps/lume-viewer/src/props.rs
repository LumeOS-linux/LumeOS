// SPDX-License-Identifier: GPL-3.0-only
//! The properties pane (Alt+Return, F9): image size, format, file size,
//! dates, folder, and the EXIF basics when the file has them.
//!
//! Disk reads (stat + EXIF) run in `spawn_blocking` only while the pane is
//! open; a generation counter drops stale completions after navigation or
//! close. Dimensions and animation come from the already-decoded image.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Local, NaiveDate};
use cosmic::app::Task;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Length};
use cosmic::{Element, widget};
use exif::{Exif, In, Rational, Reader, Tag, Value};
use lume_ui::symbol::{sym, symbol};

use crate::view::{ViewerLook, fill_color, hairline};

pub const PANE_WIDTH: f32 = 300.0;

#[derive(Clone, Debug)]
pub enum Message {
    Toggle,
    Ready(u64, Arc<Props>),
}

#[derive(Default)]
pub struct State {
    pub open: bool,
    generation: u64,
    /// Current image path, remembered while closed so opening reads it.
    path: Option<PathBuf>,
    props: Option<Arc<Props>>,
}

/// File metadata and EXIF read off the UI thread.
#[derive(Debug)]
pub struct Props {
    path: PathBuf,
    file_name: String,
    folder: String,
    format: String,
    file_size: Option<String>,
    created: Option<String>,
    modified: Option<String>,
    exif: Option<ExifProps>,
}

#[derive(Debug)]
struct ExifProps {
    camera: Option<String>,
    lens: Option<String>,
    taken: Option<String>,
    exposure: Option<String>,
    aperture: Option<String>,
    iso: Option<String>,
    focal_length: Option<String>,
    gps: Option<String>,
}

impl ExifProps {
    fn is_empty(&self) -> bool {
        self.camera.is_none()
            && self.lens.is_none()
            && self.taken.is_none()
            && self.exposure.is_none()
            && self.aperture.is_none()
            && self.iso.is_none()
            && self.focal_length.is_none()
            && self.gps.is_none()
    }
}

/// The current image changed: read its properties again if the pane is open.
pub fn refresh(state: &mut State, path: &Path) -> Task<crate::Message> {
    state.path = Some(path.to_path_buf());
    state.generation = state.generation.wrapping_add(1);
    state.props = None;
    if state.open {
        read_task(state.generation, path.to_path_buf())
    } else {
        Task::none()
    }
}

pub fn update(state: &mut State, path: Option<&Path>, msg: Message) -> Task<crate::Message> {
    match msg {
        Message::Toggle => {
            state.open = !state.open;
            state.generation = state.generation.wrapping_add(1);
            if !state.open {
                return Task::none();
            }
            match path {
                Some(p) => {
                    let p = p.to_path_buf();
                    // Keep the cached properties if we are reopening the same
                    // image (no flash), while refreshing from disk in the background.
                    if state.props.as_ref().is_some_and(|pr| pr.path != p) {
                        state.props = None;
                    }
                    state.path = Some(p.clone());
                    read_task(state.generation, p)
                }
                None => {
                    state.path = None;
                    state.props = None;
                    Task::none()
                }
            }
        }
        Message::Ready(generation, props) => {
            if state.open && generation == state.generation {
                state.props = Some(props);
            }
            Task::none()
        }
    }
}

fn read_task(generation: u64, path: PathBuf) -> Task<crate::Message> {
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || read_props(path)).await;
        match result {
            Ok(props) => crate::Message::Props(Message::Ready(generation, Arc::new(props))),
            Err(_) => crate::Message::Nop,
        }
    })
}

/// The LumeOS Properties inspector pane, beside the stage, when open.
pub fn view(state: &State, dims: Option<(u32, u32)>, animated: bool, look: ViewerLook) -> Option<Element<'_, crate::Message>> {
    if !state.open {
        return None;
    }

    let close_btn = widget::button::custom(
        widget::container(symbol(sym::XMARK, 11.0, Weight::Semibold).class(cosmic::style::Text::Color(look.fg_subtle)))
            .width(26)
            .height(26)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(|_, _| widget::button::Style::new()),
        disabled: Box::new(|_| widget::button::Style::new()),
        hovered: Box::new(move |_, _| {
            let mut st = widget::button::Style::new();
            st.background = Some(Background::Color(look.hover_bg));
            st.border_radius = 13.0.into();
            st
        }),
        pressed: Box::new(move |_, _| {
            let mut st = widget::button::Style::new();
            st.background = Some(Background::Color(look.pressed_bg));
            st.border_radius = 13.0.into();
            st
        }),
    })
    .on_press(crate::Message::Props(Message::Toggle));

    let top = widget::container(
        widget::row::with_children(vec![
            widget::text("Properties")
                .size(lume_ui::text::px(14.5))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill)
                .into(),
            close_btn.into(),
        ])
        .align_y(Alignment::Center),
    )
    .padding([14, 16, 10, 16])
    .width(Length::Fill);

    let body: Element<'_, crate::Message> = if let Some(props) = &state.props {
        let mut image_rows: Vec<(&'static str, String)> = Vec::new();
        if !props.file_name.is_empty() {
            image_rows.push(("File Name", props.file_name.clone()));
        }
        if !props.folder.is_empty() {
            image_rows.push(("Folder", props.folder.clone()));
        }
        let format = if animated {
            format!("{} (animated)", props.format)
        } else {
            props.format.clone()
        };
        image_rows.push(("Format", format));
        if let Some((w, h)) = dims {
            image_rows.push(("Dimensions", format_dims(w, h)));
        }
        if let Some(size) = &props.file_size {
            image_rows.push(("File Size", size.clone()));
        }
        if let Some(created) = &props.created {
            image_rows.push(("Created", created.clone()));
        }
        if let Some(modified) = &props.modified {
            image_rows.push(("Modified", modified.clone()));
        }

        let mut sections = widget::column::with_capacity(2)
            .push(prop_group("IMAGE", image_rows, look))
            .spacing(16);

        if let Some(exif) = &props.exif {
            let mut camera_rows: Vec<(&'static str, String)> = Vec::new();
            if let Some(v) = &exif.camera {
                camera_rows.push(("Camera", v.clone()));
            }
            if let Some(v) = &exif.lens {
                camera_rows.push(("Lens", v.clone()));
            }
            if let Some(v) = &exif.taken {
                camera_rows.push(("Date Taken", v.clone()));
            }
            if let Some(v) = &exif.exposure {
                camera_rows.push(("Exposure", v.clone()));
            }
            if let Some(v) = &exif.aperture {
                camera_rows.push(("Aperture", v.clone()));
            }
            if let Some(v) = &exif.iso {
                camera_rows.push(("ISO", v.clone()));
            }
            if let Some(v) = &exif.focal_length {
                camera_rows.push(("Focal Length", v.clone()));
            }
            if let Some(v) = &exif.gps {
                camera_rows.push(("GPS", v.clone()));
            }
            if !camera_rows.is_empty() {
                sections = sections.push(prop_group("CAMERA", camera_rows, look));
            }
        }

        lume_ui::scroll::thin(widget::container(sections).padding([4, 14, 18, 14]).width(Length::Fill))
            .class(cosmic::style::iced::Scrollable::Minimal)
            .height(Length::Fill)
            .into()
    } else if state.path.is_none() {
        widget::container(widget::text("No image open").size(lume_ui::text::px(12.5)).class(cosmic::style::Text::Color(look.fg_subtle)))
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        widget::Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let pane = widget::container(widget::column::with_children(vec![top.into(), body]))
        .width(Length::Fixed(PANE_WIDTH))
        .height(Length::Fill)
        .class(fill_color(look.sidebar_bg, look.fg));

    Some(pane.into())
}

fn prop_group(title: &'static str, rows: Vec<(&'static str, String)>, look: ViewerLook) -> Element<'static, crate::Message> {
    let heading = widget::container(
        widget::text(title)
            .size(lume_ui::text::px(10.5))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(look.fg_subtle)),
    )
    .padding([0, 6]);

    let n = rows.len();
    let mut col = widget::column::with_capacity(n * 2);
    for (i, (label, value)) in rows.into_iter().enumerate() {
        let item = widget::container(
            widget::column::with_children(vec![
                widget::text(label).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
                widget::text(value)
                    .size(lume_ui::text::px(12.5))
                    .wrapping(Wrapping::WordOrGlyph)
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
            ])
            .spacing(2),
        )
        .padding([8, 12])
        .width(Length::Fill);
        col = col.push(item);
        if i + 1 < n {
            col = col.push(widget::container(hairline(look.divider, Length::Fill, Length::Fixed(1.0))).padding([0, 12]));
        }
    }

    let card = widget::container(col)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(look.card_bg)),
            border: Border { radius: 12.0.into(), width: 1.0, color: look.pill_edge },
            ..Default::default()
        })));

    widget::column::with_children(vec![heading.into(), card.into()])
        .spacing(6)
        .width(Length::Fill)
        .into()
}

// ---------------------------------------------------------------------------
// Blocking metadata & EXIF extraction

fn read_props(path: PathBuf) -> Props {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let folder = format_folder(path.parent());
    let format = format_name(&path);

    let (file_size, created, modified) = match std::fs::metadata(&path) {
        Ok(meta) => (
            Some(format_size(meta.len())),
            meta.created().ok().map(format_time),
            meta.modified().ok().map(format_time),
        ),
        Err(_) => (None, None, None),
    };

    let exif = read_exif(&path);
    Props { path, file_name, folder, format, file_size, created, modified, exif }
}

fn format_folder(parent: Option<&Path>) -> String {
    let Some(dir) = parent else { return String::new() };
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if dir == home {
            return "~".to_string();
        }
        if let Ok(rel) = dir.strip_prefix(&home) {
            return format!("~/{}", rel.display());
        }
    }
    dir.display().to_string()
}

fn format_name(path: &Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jpg" | "jpeg" | "jpe" | "jfif") => "JPEG image".to_string(),
        Some("png" | "apng") => "PNG image".to_string(),
        Some("webp") => "WebP image".to_string(),
        Some("heic") => "HEIC image".to_string(),
        Some("heif") => "HEIF image".to_string(),
        Some("avif") => "AVIF image".to_string(),
        Some("svg" | "svgz") => "SVG image".to_string(),
        Some("gif") => "GIF image".to_string(),
        Some("bmp" | "dib") => "BMP image".to_string(),
        Some("tif" | "tiff") => "TIFF image".to_string(),
        Some("qoi") => "QOI image".to_string(),
        Some("ico") => "ICO image".to_string(),
        Some("jxl") => "JPEG XL image".to_string(),
        Some("tga") => "TGA image".to_string(),
        Some("exr") => "OpenEXR image".to_string(),
        Some("hdr") => "Radiance HDR image".to_string(),
        Some("dds") => "DDS image".to_string(),
        Some("pbm" | "pgm" | "ppm" | "pnm") => "PNM image".to_string(),
        Some("ff") => "Farbfeld image".to_string(),
        Some(other) if !other.is_empty() => format!("{} image", other.to_ascii_uppercase()),
        _ => "Image".to_string(),
    }
}

fn format_dims(w: u32, h: u32) -> String {
    let mp = (u64::from(w) * u64::from(h)) as f64 / 1_000_000.0;
    if mp >= 0.05 {
        format!("{w} × {h} ({mp:.1} MP)")
    } else {
        format!("{w} × {h}")
    }
}

/// SI (base-1000) file size, matching GNOME's `g_format_size`.
fn format_size(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else if bytes < 1_000_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    }
}

fn format_time(time: SystemTime) -> String {
    let local: DateTime<Local> = time.into();
    local.format("%-d %b %Y, %H:%M").to_string()
}

fn read_exif(path: &Path) -> Option<ExifProps> {
    let file = File::open(path).ok()?;
    let exif = Reader::new().read_from_container(&mut BufReader::new(file)).ok()?;
    let info = ExifProps {
        camera: exif_camera(&exif),
        lens: exif_ascii(&exif, Tag::LensModel),
        taken: exif_date(&exif),
        exposure: exif_exposure(&exif),
        aperture: exif_aperture(&exif),
        iso: exif_iso(&exif),
        focal_length: exif_focal_length(&exif),
        gps: exif_gps(&exif),
    };
    (!info.is_empty()).then_some(info)
}

fn exif_ascii(exif: &Exif, tag: Tag) -> Option<String> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let Value::Ascii(ref slices) = field.value else { return None };
    let raw = slices.first()?;
    let s = String::from_utf8_lossy(raw);
    let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!s.is_empty()).then(|| s.to_string())
}

fn exif_rational(exif: &Exif, tag: Tag) -> Option<Rational> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let Value::Rational(ref values) = field.value else { return None };
    values.first().copied()
}

/// Make + Model without repeating the manufacturer when Model already begins with it.
fn exif_camera(exif: &Exif) -> Option<String> {
    combine_camera(exif_ascii(exif, Tag::Make), exif_ascii(exif, Tag::Model))
}

fn combine_camera(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) => {
            let make_l = make.to_ascii_lowercase();
            let model_l = model.to_ascii_lowercase();
            // e.g. Make="NIKON CORPORATION", Model="NIKON D850"
            let brand = make_l.split_whitespace().next().unwrap_or("");
            let starts_with_brand = !brand.is_empty()
                && (model_l == brand
                    || model_l.strip_prefix(brand).is_some_and(|rest| rest.starts_with([' ', '-'])));
            if model_l.starts_with(&make_l) || starts_with_brand {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (None, Some(model)) => Some(model),
        (Some(make), None) => Some(make),
        (None, None) => None,
    }
}

fn exif_date(exif: &Exif) -> Option<String> {
    let field = exif.get_field(Tag::DateTimeOriginal, In::PRIMARY)?;
    let Value::Ascii(ref slices) = field.value else { return None };
    let raw = slices.first()?;
    match exif::DateTime::from_ascii(raw) {
        Ok(dt) => {
            let date = NaiveDate::from_ymd_opt(i32::from(dt.year), u32::from(dt.month), u32::from(dt.day))?;
            let naive = date.and_hms_opt(u32::from(dt.hour), u32::from(dt.minute), u32::from(dt.second))?;
            Some(naive.format("%-d %b %Y, %H:%M").to_string())
        }
        Err(_) => {
            let s = String::from_utf8_lossy(raw);
            let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
            (!s.is_empty() && !s.starts_with("0000:00:00")).then(|| s.to_string())
        }
    }
}

fn exif_exposure(exif: &Exif) -> Option<String> {
    format_exposure(exif_rational(exif, Tag::ExposureTime)?)
}

fn format_exposure(r: Rational) -> Option<String> {
    if r.num == 0 || r.denom == 0 {
        return None;
    }
    if r.num < r.denom {
        let inv = f64::from(r.denom) / f64::from(r.num);
        let rounded = inv.round();
        if inv >= 1.5 && (inv - rounded).abs() / inv < 0.02 {
            Some(format!("1/{} s", rounded as u64))
        } else if r.num == 1 {
            Some(format!("1/{} s", r.denom))
        } else {
            Some(format!("{:.1} s", r.to_f64()))
        }
    } else {
        let secs = r.to_f64();
        if (secs - secs.round()).abs() < 0.05 {
            Some(format!("{} s", secs.round() as u64))
        } else {
            Some(format!("{secs:.1} s"))
        }
    }
}

fn exif_aperture(exif: &Exif) -> Option<String> {
    format_aperture(exif_rational(exif, Tag::FNumber)?)
}

fn format_aperture(r: Rational) -> Option<String> {
    if r.num == 0 || r.denom == 0 {
        return None;
    }
    let f = r.to_f64();
    if (f - f.round()).abs() < 0.05 {
        Some(format!("f/{:.0}", f.round()))
    } else {
        Some(format!("f/{f:.1}"))
    }
}

fn exif_iso(exif: &Exif) -> Option<String> {
    let field = exif.get_field(Tag::PhotographicSensitivity, In::PRIMARY)?;
    let iso = field.value.get_uint(0)?;
    (iso > 0).then(|| iso.to_string())
}

fn exif_focal_length(exif: &Exif) -> Option<String> {
    format_focal_length(exif_rational(exif, Tag::FocalLength)?)
}

fn format_focal_length(r: Rational) -> Option<String> {
    if r.num == 0 || r.denom == 0 {
        return None;
    }
    let mm = r.to_f64();
    if (mm - mm.round()).abs() < 0.05 {
        Some(format!("{} mm", mm.round() as u64))
    } else {
        Some(format!("{mm:.1} mm"))
    }
}

fn exif_gps(exif: &Exif) -> Option<String> {
    let lat = gps_coord(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "N", "S")?;
    let lon = gps_coord(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "E", "W")?;
    Some(format!("{lat:.5}, {lon:.5}"))
}

fn gps_coord(exif: &Exif, tag: Tag, ref_tag: Tag, pos_ref: &str, neg_ref: &str) -> Option<f64> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let Value::Rational(ref parts) = field.value else { return None };
    if parts.len() < 3 || parts[..3].iter().any(|r| r.denom == 0) {
        return None;
    }
    let deg = parts[0].to_f64() + parts[1].to_f64() / 60.0 + parts[2].to_f64() / 3600.0;
    if !deg.is_finite() {
        return None;
    }
    let ref_val = exif_ascii(exif, ref_tag)?;
    let sign = if ref_val.eq_ignore_ascii_case(neg_ref) {
        -1.0
    } else if ref_val.eq_ignore_ascii_case(pos_ref) {
        1.0
    } else {
        return None;
    };
    Some(deg * sign)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dimensions_and_size() {
        assert_eq!(format_dims(4032, 3024), "4032 × 3024 (12.2 MP)");
        assert_eq!(format_dims(64, 64), "64 × 64");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1_500), "1.5 KB");
        assert_eq!(format_size(2_450_000), "2.5 MB");
    }

    #[test]
    fn formats_friendly_names() {
        assert_eq!(format_name(Path::new("a.JPG")), "JPEG image");
        assert_eq!(format_name(Path::new("a.png")), "PNG image");
        assert_eq!(format_name(Path::new("a.webp")), "WebP image");
        assert_eq!(format_name(Path::new("a.heic")), "HEIC image");
        assert_eq!(format_name(Path::new("a.svg")), "SVG image");
        assert_eq!(format_name(Path::new("a.gif")), "GIF image");
    }

    #[test]
    fn deduplicates_camera_make() {
        assert_eq!(
            combine_camera(Some("Canon".into()), Some("Canon EOS R5".into())),
            Some("Canon EOS R5".into())
        );
        assert_eq!(
            combine_camera(Some("NIKON CORPORATION".into()), Some("NIKON D850".into())),
            Some("NIKON D850".into())
        );
        assert_eq!(
            combine_camera(Some("Apple".into()), Some("iPhone 15 Pro".into())),
            Some("Apple iPhone 15 Pro".into())
        );
    }

    #[test]
    fn formats_exif_rationals() {
        assert_eq!(format_exposure(Rational { num: 1, denom: 250 }), Some("1/250 s".into()));
        assert_eq!(format_exposure(Rational { num: 10, denom: 2500 }), Some("1/250 s".into()));
        assert_eq!(format_exposure(Rational { num: 2, denom: 1 }), Some("2 s".into()));
        assert_eq!(format_aperture(Rational { num: 18, denom: 10 }), Some("f/1.8".into()));
        assert_eq!(format_aperture(Rational { num: 8, denom: 1 }), Some("f/8".into()));
        assert_eq!(format_focal_length(Rational { num: 26, denom: 1 }), Some("26 mm".into()));
        assert_eq!(format_focal_length(Rational { num: 425, denom: 100 }), Some("4.2 mm".into()));
    }
}
