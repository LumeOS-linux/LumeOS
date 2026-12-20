//! Icon decoding off the UI thread. lume-launcherd already rasterized every
//! app icon to a PNG in ~/.cache/lumeos/launcher-icons, so here a PNG is
//! decoded once, scaled to the row size and kept as a GPU-ready RGBA handle.

use cosmic::iced::widget::image::Handle;

// Row icon is 22 logical px -> 44 physical px at 2x HiDPI; 48 px stays razor
// sharp at up to 2x while cutting CPU masking work and GPU atlas VRAM by 44%.
const SIZE: u32 = 48;

pub async fn decode(paths: Vec<String>) -> Vec<(String, Option<Handle>)> {
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|p| {
                let handle = decode_one(&p);
                (p, handle)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

fn decode_one(path: &str) -> Option<Handle> {
    let img = image::open(path).ok()?.into_rgba8();
    let img = if img.width() > SIZE || img.height() > SIZE {
        image::imageops::resize(&img, SIZE, SIZE, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (w, h) = img.dimensions();
    let masked = lume_ui::lume_icons::squircle_mask_rgba(img.as_raw(), w, h, SIZE);
    Some(Handle::from_rgba(SIZE, SIZE, masked))
}
