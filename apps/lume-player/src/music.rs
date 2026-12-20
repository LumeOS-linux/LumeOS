// SPDX-License-Identifier: GPL-3.0-only
//! Music: the current item's tags and cover, and the music view (an audio
//! file: cover, title, artist, album, playback controls, and the queue).

use std::path::{Path, PathBuf};

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{self, Alignment, Background, Border, Color, ContentFit, Length};
use cosmic::widget;
use cosmic::{Element, Theme};
use cosmic_player::iced_video_player::gst;

use crate::queue::Repeat;
use crate::{App, Message, VOLUME_MAX};

/// Folder cover filenames in preference order (matched case-insensitively).
const COVER_NAMES: &[&str] = &[
    "cover.jpg",
    "cover.png",
    "folder.jpg",
    "folder.png",
    "front.jpg",
    "Cover.jpg",
    "Folder.jpg",
    "AlbumArt.jpg",
];

const COVER_SIZE: f32 = 280.0;
const PLAYER_MAX_WIDTH: f32 = 420.0;
const QUEUE_MIN_WIDTH: f32 = 760.0;
const QUEUE_WIDTH: f32 = 280.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
enum CoverSource {
    #[default]
    None,
    Folder,
    Preview,
    Embedded,
}

#[derive(Clone, Debug, Default)]
pub struct Meta {
    /// The file name without extension, until the tags arrive.
    pub name: Option<String>,
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: String,
    pub track: Option<u32>,
    /// The embedded picture, else the folder's cover.jpg/folder.jpg/….
    pub cover: Option<widget::image::Handle>,
    /// The cover as a file, for MPRIS `mpris:artUrl`.
    pub cover_url: Option<url::Url>,
    cover_source: CoverSource,
    cover_hash: Option<u64>,
}

impl Meta {
    /// Before the tags: the file name (percent-decoded, without extension),
    /// and the folder's cover file if any.
    pub fn from_url(url: &url::Url) -> Self {
        let name = stem_from_url(url);
        let mut meta = Meta { name, ..Default::default() };
        if url.scheme() == "file"
            && let Ok(path) = url.to_file_path()
            && let Some(dir) = path.parent()
            && let Some(cover_path) = find_folder_cover(dir)
        {
            meta.cover = Some(widget::image::Handle::from_path(&cover_path));
            meta.cover_url = url::Url::from_file_path(&cover_path).ok();
            meta.cover_source = CoverSource::Folder;
        }
        meta
    }

    /// Folds a tag list in (playbin sends several); true if anything shown changed.
    pub fn merge(&mut self, tags: &gst::TagList) -> bool {
        let mut changed = false;

        if let Some(title) = tags.get::<gst::tags::Title>() {
            let title = title.get().trim();
            if !title.is_empty() && self.title.as_deref() != Some(title) {
                self.title = Some(title.to_string());
                changed = true;
            }
        }

        let mut artists = Vec::new();
        for tag in tags.iter_tag::<gst::tags::Artist>() {
            let artist = tag.get().trim();
            if !artist.is_empty() && !artists.iter().any(|a: &String| a == artist) {
                artists.push(artist.to_string());
            }
        }
        if !artists.is_empty() && self.artists != artists {
            self.artists = artists;
            changed = true;
        }

        if let Some(album) = tags.get::<gst::tags::Album>() {
            let album = album.get().trim();
            if !album.is_empty() && self.album != album {
                self.album = album.to_string();
                changed = true;
            }
        }

        if let Some(track) = tags.get::<gst::tags::TrackNumber>() {
            let n = track.get();
            if n > 0 && self.track != Some(n) {
                self.track = Some(n);
                changed = true;
            }
        }

        if let Some((source, sample)) = pick_embedded_image(tags)
            && source >= self.cover_source
            && let Some(buffer) = sample.buffer()
            && let Ok(map) = buffer.map_readable()
        {
            let bytes = map.as_slice();
            if !bytes.is_empty() {
                let hash = fnv1a_64(bytes);
                if self.cover_source < source || self.cover_hash != Some(hash) {
                    let ext = image_ext(sample.caps());
                    self.cover = Some(widget::image::Handle::from_bytes(bytes.to_vec()));
                    self.cover_url = cache_cover(bytes, hash, ext);
                    self.cover_source = source;
                    self.cover_hash = Some(hash);
                    changed = true;
                }
            }
        }

        changed
    }

    pub fn title_or_name(&self) -> Option<String> {
        self.title.clone().or_else(|| self.name.clone())
    }

    /// The window's title, in the header and for the compositor: the tag's
    /// title, else the file's name, else the app's.
    pub fn window_title(&self) -> String {
        self.title_or_name().unwrap_or_else(|| "Player".into())
    }
}

/// The view for an audio file. `player` is the (zero-size) VideoPlayer
/// widget: it must stay in the tree, it drives the bus (EOS, tags).
pub fn view<'a>(app: &'a App, player: Element<'a, Message>) -> Element<'a, Message> {
    let dark = app.look.dark;
    let body = widget::responsive(move |size| {
        if size.width >= QUEUE_MIN_WIDTH {
            widget::row::with_children(vec![player_pane(app), divider(dark), queue_pane(app)])
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            player_pane(app)
        }
    });

    let root = widget::row::with_children(vec![player, body.into()])
        .width(Length::Fill)
        .height(Length::Fill);

    widget::container(root)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(crate::view::fill(move |_: &Theme| crate::view::content_bg(dark)))
        .into()
}

fn player_pane(app: &App) -> Element<'_, Message> {
    let mut col = widget::column::with_capacity(8)
        .width(Length::Fill)
        .max_width(PLAYER_MAX_WIDTH)
        .spacing(12)
        .align_x(Alignment::Center);

    if let Some(err) = &app.error {
        col = col.push(
            widget::container(lume_ui::text::body(err.as_str()).wrapping(Wrapping::None))
                .center_x(Length::Fill)
                .clip(true),
        );
    }

    col = col.push(cover(app));
    col = col.push(metadata(app));
    col = col.push(crate::view::seek_bar(app));
    col = col.push(transport(app));
    col = col.push(volume(app));

    widget::container(col)
        .center(Length::Fill)
        .padding([20, 24])
        .into()
}

fn cover(app: &App) -> Element<'_, Message> {
    let dark = app.look.dark;
    if let Some(handle) = &app.meta.cover {
        widget::image(handle.clone())
            .width(Length::Fixed(COVER_SIZE))
            .height(Length::Fixed(COVER_SIZE))
            .content_fit(ContentFit::Cover)
            .border_radius(lume_ui::tokens::RADIUS_GROUP)
            .into()
    } else {
        widget::container(widget::icon::from_name("audio-x-generic-symbolic").size(96))
            .width(Length::Fixed(COVER_SIZE))
            .height(Length::Fixed(COVER_SIZE))
            .center(Length::Fixed(COVER_SIZE))
            .class(cosmic::style::Container::Custom(Box::new(move |theme: &Theme| {
                let bg = if dark {
                    Color::from_rgb(0.118, 0.118, 0.129)
                } else {
                    Color::from_rgb(0.937, 0.937, 0.945)
                };
                let mut icon: Color = theme.cosmic().on_bg_color().into();
                icon.a *= 0.45;
                iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    icon_color: Some(icon),
                    border: Border {
                        radius: lume_ui::tokens::RADIUS_GROUP.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })))
            .into()
    }
}

fn metadata(app: &App) -> Element<'_, Message> {
    let mut col = widget::column::with_capacity(3)
        .width(Length::Fill)
        .spacing(4)
        .align_x(Alignment::Center);

    let title = app.meta.title_or_name().unwrap_or_default();
    col = col.push(
        widget::container(lume_ui::text::emphasized(title, lume_ui::text::Style::Title2).wrapping(Wrapping::None))
            .center_x(Length::Fill)
            .clip(true),
    );

    if !app.meta.artists.is_empty() {
        col = col.push(
            widget::container(lume_ui::text::body(app.meta.artists.join(", ")).wrapping(Wrapping::None))
                .center_x(Length::Fill)
                .clip(true),
        );
    }

    if !app.meta.album.is_empty() {
        col = col.push(
            widget::container(
                lume_ui::text::body(app.meta.album.as_str())
                    .class(cosmic::style::Text::Custom(lume_ui::dim))
                    .wrapping(Wrapping::None),
            )
            .center_x(Length::Fill)
            .clip(true),
        );
    }

    col.into()
}

fn transport(app: &App) -> Element<'_, Message> {
    let shuffle_on = app.queue.shuffle;
    let shuffle = toggle_circle_button(
        "media-playlist-shuffle-symbolic",
        shuffle_on,
        Message::Shuffle(!shuffle_on),
    );

    let prev = lume_ui::circle_button(
        widget::icon::from_name("media-skip-backward-symbolic").handle(),
        Some(Message::Previous),
    );

    let play_icon = if app.paused() {
        "media-playback-start-symbolic"
    } else {
        "media-playback-pause-symbolic"
    };
    let play = widget::button::custom(
        widget::container(widget::icon::from_name(play_icon).size(22)).center(Length::Fill),
    )
    .width(48)
    .height(48)
    .padding(0)
    .class(lume_ui::flat_class(0.12, 24.0))
    .on_press(Message::PlayPause);

    let next = lume_ui::circle_button(
        widget::icon::from_name("media-skip-forward-symbolic").handle(),
        app.queue.can_next().then_some(Message::Next),
    );

    let (repeat_icon, next_repeat) = match app.queue.repeat {
        Repeat::Off => ("media-playlist-repeat-symbolic", Repeat::All),
        Repeat::All => ("media-playlist-repeat-symbolic", Repeat::One),
        Repeat::One => ("media-playlist-repeat-song-symbolic", Repeat::Off),
    };
    let repeat = toggle_circle_button(
        repeat_icon,
        app.queue.repeat != Repeat::Off,
        Message::Repeat(next_repeat),
    );

    widget::row::with_children(vec![shuffle, prev, play.into(), next, repeat])
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
}

fn toggle_circle_button<'a>(icon: &'static str, active: bool, on_press: Message) -> Element<'a, Message> {
    widget::button::custom(widget::icon::from_name(icon).size(16))
        .width(34)
        .height(34)
        .padding(9)
        .class(lume_ui::flat_class(if active { 0.12 } else { 0.0 }, 17.0))
        .on_press(on_press)
        .into()
}

fn volume(app: &App) -> Element<'_, Message> {
    let icon = if app.muted || app.volume <= 0.0 {
        "audio-volume-muted-symbolic"
    } else if app.volume < 0.34 {
        "audio-volume-low-symbolic"
    } else if app.volume < 0.67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let mute = lume_ui::circle_button(widget::icon::from_name(icon).handle(), Some(Message::ToggleMute));
    let slider = widget::slider(0.0..=VOLUME_MAX, if app.muted { 0.0 } else { app.volume }, Message::Volume)
        .step(0.01)
        .width(Length::Fixed(160.0))
        .class(lume_ui::slider_class());
    widget::row::with_children(vec![mute, slider.into()])
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
}

fn divider<'a>(dark: bool) -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(1)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_: &Theme| {
            let color = if dark {
                Color::from_rgb(0.14, 0.14, 0.15)
            } else {
                Color::from_rgb(0.90, 0.90, 0.91)
            };
            iced::widget::container::Style {
                background: Some(Background::Color(color)),
                ..Default::default()
            }
        })))
        .into()
}

fn queue_pane(app: &App) -> Element<'_, Message> {
    let header = widget::container(
        lume_ui::text::emphasized("Queue", lume_ui::text::Style::Subheadline).class(cosmic::style::Text::Custom(lume_ui::dim)),
    )
    .padding([14, 16, 6, 16]);

    let mut list = widget::column::with_capacity(app.queue.items.len()).spacing(2).width(Length::Fill);
    for (i, name) in app.queue.names.iter().enumerate() {
        let current = i == app.queue.index;
        let name = name.as_str();
        let number = widget::container(
            lume_ui::text::mono(format!("{}", i + 1), lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Custom(lume_ui::dim)),
        )
        .width(Length::Fixed(26.0))
        .align_x(iced::alignment::Horizontal::Right);

        let label = lume_ui::text::styled(name, lume_ui::text::Style::Body, current).wrapping(Wrapping::None);
        let label = widget::container(label).width(Length::Fill).clip(true);

        let row = widget::row::with_children(vec![number.into(), label.into()])
            .spacing(10)
            .width(Length::Fill)
            .align_y(Alignment::Center);

        list = list.push(
            widget::button::custom(row)
                .width(Length::Fill)
                .padding([8, 10])
                .class(lume_ui::flat_class(
                    if current { 0.10 } else { 0.0 },
                    lume_ui::tokens::RADIUS_SELECTION,
                ))
                .on_press(Message::Jump(i)),
        );
    }

    let scroll = lume_ui::scroll::thin(widget::container(list).padding([4, 8, 12, 8]).width(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill);

    widget::column::with_children(vec![header.into(), scroll.into()])
        .width(Length::Fixed(QUEUE_WIDTH))
        .height(Length::Fill)
        .into()
}

/// File stem of `url`, percent-decoded (pure string/path work, no disk I/O).
pub(crate) fn stem_from_url(url: &url::Url) -> Option<String> {
    if url.scheme() == "file"
        && let Ok(path) = url.to_file_path()
        && let Some(stem) = path.file_stem()
    {
        let s = stem.to_string_lossy().into_owned();
        if !s.is_empty() {
            return Some(s);
        }
    }
    let seg = url.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = percent_decode(seg);
    let stem = decoded
        .rsplit_once('.')
        .filter(|(s, _)| !s.is_empty())
        .map_or(decoded.as_str(), |(s, _)| s);
    (!stem.is_empty()).then(|| stem.to_string())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Scans `dir` once for the highest-priority cover image file (case-insensitive).
fn find_folder_cover(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(usize, bool, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rank) = COVER_NAMES.iter().position(|c| c.eq_ignore_ascii_case(name)) else {
            continue;
        };
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() || (!ft.is_file() && !(ft.is_symlink() && path.is_file())) {
            continue;
        }
        let exact = COVER_NAMES[rank] == name;
        let better = match &best {
            None => true,
            Some((best_rank, best_exact, _)) => rank < *best_rank || (rank == *best_rank && exact && !*best_exact),
        };
        if better {
            best = Some((rank, exact, path));
        }
    }
    best.map(|(_, _, path)| path)
}

fn pick_embedded_image(tags: &gst::TagList) -> Option<(CoverSource, gst::Sample)> {
    if let Some(img) = tags.get::<gst::tags::Image>() {
        return Some((CoverSource::Embedded, img.get()));
    }
    if let Some(preview) = tags.get::<gst::tags::PreviewImage>() {
        return Some((CoverSource::Preview, preview.get()));
    }
    None
}

fn image_ext(caps: Option<&gst::CapsRef>) -> &'static str {
    let mime = caps.and_then(|c| c.structure(0)).map(|s| s.name().as_str());
    match mime {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        _ => "jpg",
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

const COVER_CACHE_MAX: usize = 8;

fn cache_cover(bytes: &[u8], hash: u64, ext: &str) -> Option<url::Url> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("lume-player");
    cache_cover_in(&dir, bytes, hash, ext)
}

fn cache_cover_in(dir: &Path, bytes: &[u8], hash: u64, ext: &str) -> Option<url::Url> {
    let path = dir.join(format!("cover-{hash:016x}.{ext}"));
    if path.exists() {
        if let Ok(file) = std::fs::File::options().write(true).open(&path) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
    } else {
        if let Err(err) = std::fs::create_dir_all(dir) {
            log::warn!("failed to create cover cache dir {}: {err}", dir.display());
            return None;
        }
        if let Err(err) = std::fs::write(&path, bytes) {
            log::warn!("failed to write cover {}: {err}", path.display());
            return None;
        }
        prune_cover_cache(dir, &path, COVER_CACHE_MAX);
    }
    url::Url::from_file_path(&path).ok()
}

fn prune_cover_cache(dir: &Path, keep: &Path, max: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.as_path() == keep {
                return None;
            }
            let name = entry.file_name();
            if !name.to_str().is_some_and(|n| n.starts_with("cover-")) {
                return None;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, path))
        })
        .collect();

    let keep_others = max.saturating_sub(1);
    if others.len() <= keep_others {
        return;
    }
    others.sort_by(|(a_time, a_path), (b_time, b_path)| {
        b_time.cmp(a_time).then_with(|| b_path.cmp(a_path))
    });
    for (_, stale) in others.into_iter().skip(keep_others) {
        let _ = std::fs::remove_file(stale);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[test]
    fn window_title_is_the_tag_then_the_name_then_the_app() {
        let mut meta = Meta::default();
        assert_eq!(meta.window_title(), "Player");
        meta.name = Some("clip".into());
        assert_eq!(meta.window_title(), "clip");
        meta.title = Some("Song".into());
        assert_eq!(meta.window_title(), "Song");
    }

    fn cover_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("cover-")))
            .collect()
    }

    #[test]
    fn cache_cover_keeps_at_most_eight_most_recent_files() {
        let dir = std::env::temp_dir().join(format!("lume-player-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let unrelated = dir.join("unrelated.txt");
        std::fs::write(&unrelated, b"keep").unwrap();

        let base_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut paths = Vec::new();
        for i in 0u64..25 {
            let bytes = format!("cover-payload-{i}").into_bytes();
            let hash = fnv1a_64(&bytes);
            let url = cache_cover_in(&dir, &bytes, hash, "jpg").expect("cover url");
            let path = url.to_file_path().unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(base_time + Duration::from_secs(i)).unwrap();
            paths.push((bytes, hash, path));
            assert!(
                cover_files(&dir).len() <= COVER_CACHE_MAX,
                "cover cache exceeded cap after writing item {i}"
            );
        }

        let remaining = cover_files(&dir);
        assert_eq!(remaining.len(), COVER_CACHE_MAX);
        for (_, _, p) in &paths[25 - COVER_CACHE_MAX..] {
            assert!(p.exists(), "recent cover {} should be kept", p.display());
        }
        for (_, _, p) in &paths[..25 - COVER_CACHE_MAX] {
            assert!(!p.exists(), "older cover {} should have been pruned", p.display());
        }
        assert!(unrelated.exists(), "non-cover files must not be touched");

        // Replaying the oldest surviving cover refreshes its mtime so the next write evicts the next-oldest.
        let (reused_bytes, reused_hash, reused_path) = &paths[17];
        cache_cover_in(&dir, reused_bytes, *reused_hash, "jpg").expect("reused url");
        let extra = b"cover-payload-25";
        let extra_url = cache_cover_in(&dir, extra, fnv1a_64(extra), "png").expect("extra url");
        assert_eq!(cover_files(&dir).len(), COVER_CACHE_MAX);
        assert!(reused_path.exists(), "replayed cover should stay after mtime refresh");
        assert!(!paths[18].2.exists(), "oldest unplayed cover should be evicted");
        assert!(extra_url.to_file_path().unwrap().exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
