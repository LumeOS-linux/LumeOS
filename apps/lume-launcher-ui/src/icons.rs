//! Icon decoding off the UI thread. lume-launcherd already rasterized every
//! app icon to a PNG in ~/.cache/lumeos/launcher-icons, so here a PNG is
//! decoded once, scaled to the row size and kept as a GPU-ready RGBA handle.

use cosmic::iced::widget::image::Handle;

const SIZE: u32 = 64; // 32 logical px at up to 2x

pub async fn decode(paths: Vec<String>) -> Vec<(String, Handle)> {
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter_map(|p| {
                let img = image::open(&p).ok()?.into_rgba8();
                let img = if img.width() > SIZE || img.height() > SIZE {
                    image::imageops::resize(&img, SIZE, SIZE, image::imageops::FilterType::Triangle)
                } else {
                    img
                };
                let (w, h) = img.dimensions();
                let masked = lume_ui::lume_icons::squircle_mask_rgba(img.as_raw(), w, h, SIZE);
                Some((p, Handle::from_rgba(SIZE, SIZE, masked)))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}
