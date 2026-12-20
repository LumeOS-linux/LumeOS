use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::ops::RangeBounds;

pub const MAX_WRITE_SIZE: usize = 100 * 1024;

const MAX_WRITE_SIZE_U64: NonZeroU64 = NonZeroU64::new(MAX_WRITE_SIZE as u64)
    .expect("MAX_WRITE_SIZE must be non-zero");

#[derive(Debug)]
pub struct Buffer<T> {
    label: &'static str,
    size: u64,
    usage: wgpu::BufferUsages,
    pub(crate) raw: wgpu::Buffer,
    type_: PhantomData<T>,
}

impl<T: bytemuck::Pod> Buffer<T> {
    pub fn new(
        device: &wgpu::Device,
        label: &'static str,
        amount: usize,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let size = next_copy_size::<T>(amount);

        let raw = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        });

        Self {
            label,
            size,
            usage,
            raw,
            type_: PhantomData,
        }
    }

    pub fn resize(&mut self, device: &wgpu::Device, new_count: usize) -> bool {
        let new_size = next_copy_size::<T>(new_count);

        if self.size < new_size {
            self.raw = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: new_size,
                usage: self.usage,
                mapped_at_creation: false,
            });

            self.size = new_size;

            true
        } else {
            false
        }
    }

    /// Returns the size of the written bytes.
    pub fn write(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        offset: usize,
        contents: &[T],
    ) -> usize {
        let bytes: &[u8] = bytemuck::cast_slice(contents);
        let mut bytes_written = 0;

        // Split write into multiple chunks if necessary
        while bytes_written + MAX_WRITE_SIZE < bytes.len() {
            belt.write_buffer(
                encoder,
                &self.raw,
                (offset + bytes_written) as u64,
                MAX_WRITE_SIZE_U64,
            )
            .copy_from_slice(
                &bytes[bytes_written..bytes_written + MAX_WRITE_SIZE],
            );

            bytes_written += MAX_WRITE_SIZE;
        }

        // There will always be some bytes left, since the previous
        // loop guarantees `bytes_written < bytes.len()`
        let bytes_left = ((bytes.len() - bytes_written) as u64)
            .try_into()
            .expect("non-empty write");

        // Write them
        belt.write_buffer(
            encoder,
            &self.raw,
            (offset + bytes_written) as u64,
            bytes_left,
        )
        .copy_from_slice(&bytes[bytes_written..]);

        bytes.len()
    }

    pub fn slice(
        &self,
        bounds: impl RangeBounds<wgpu::BufferAddress>,
    ) -> wgpu::BufferSlice<'_> {
        self.raw.slice(bounds)
    }

    pub fn range(&self, start: usize, end: usize) -> wgpu::BufferSlice<'_> {
        self.slice(
            start as u64 * std::mem::size_of::<T>() as u64
                ..end as u64 * std::mem::size_of::<T>() as u64,
        )
    }
}

fn next_copy_size<T>(amount: usize) -> u64 {
    let align_mask = wgpu::COPY_BUFFER_ALIGNMENT - 1;

    (((std::mem::size_of::<T>() * amount).next_power_of_two() as u64
        + align_mask)
        & !align_mask)
        .max(wgpu::COPY_BUFFER_ALIGNMENT)
}

/// Tracks unused clip layers so a spike (such as opening 20 windows on a dock)
/// releases its surplus GPU layer buffers once idle, without dropping and
/// recreating layers on every frame during rapid open/close.
#[derive(Debug, Default)]
pub(crate) struct LayerTrim {
    low_frames: u8,
    low_since: Option<crate::core::time::Instant>,
}

impl LayerTrim {
    /// Minimum layers always kept warm so small UIs never churn.
    const MIN_LAYERS: usize = 2;
    /// Consecutive low-usage frames before trimming a moderate surplus.
    const GRACE_FRAMES: u8 = 8;
    /// Elapsed low-usage duration before trimming a moderate surplus.
    const GRACE_DURATION: crate::core::time::Duration =
        crate::core::time::Duration::from_secs(1);

    /// Returns the new layer count to truncate `layers` to, or `None` if all
    /// allocated layers should stay warm for now.
    pub(crate) fn trim_len(
        &mut self,
        len: usize,
        used: usize,
        now: crate::core::time::Instant,
    ) -> Option<usize> {
        let keep = used.saturating_mul(2).max(Self::MIN_LAYERS);

        if len <= keep {
            self.low_frames = 0;
            self.low_since = None;
            return None;
        }

        let since = *self.low_since.get_or_insert(now);
        self.low_frames = self.low_frames.saturating_add(1);

        // A large surplus (> 2x `keep`, e.g. 10–20 windows closing at once)
        // trims immediately on the closing frame because a quiet dock/bar may
        // not draw another frame until the next window opens. Moderate
        // surpluses (<= 2x `keep`, e.g. rapid open/close of up to 4 layers)
        // wait for the full grace window so toggling never drops and recreates
        // buffers.
        let huge_surplus = len > keep.saturating_mul(2);
        let ready = huge_surplus
            || self.low_frames >= Self::GRACE_FRAMES
            || now.saturating_duration_since(since) >= Self::GRACE_DURATION;

        if ready {
            self.low_frames = 0;
            self.low_since = None;
            Some(keep)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::time::{Duration, Instant};

    #[test]
    fn layer_trim_avoids_churn_on_rapid_toggle_and_releases_after_idle() {
        let mut trim = LayerTrim::default();
        let t0 = Instant::now();

        // Rapid open/close between 1 and 4 layers stays warm (no per-frame churn).
        // Ends on `used = 4` so the idle counter is reset before the grace check.
        let mut len = 4;
        for step in 0..11 {
            let now = t0 + Duration::from_millis(step * 50);
            let used = if step % 2 == 0 { 4 } else { 1 };
            assert_eq!(trim.trim_len(len, used, now), None);
        }

        // Moderate surplus (4 vs used=1) releases after 8 consecutive low frames.
        for frame in 1..LayerTrim::GRACE_FRAMES {
            assert_eq!(
                trim.trim_len(len, 1, t0 + Duration::from_millis(600 + u64::from(frame) * 16)),
                None
            );
        }
        assert_eq!(
            trim.trim_len(len, 1, t0 + Duration::from_millis(800)),
            Some(2)
        );

        // Elapsed time >= 1 s also releases a moderate surplus on slow-drawing windows.
        len = 4;
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(trim.trim_len(len, 1, t1), None);
        assert_eq!(
            trim.trim_len(len, 1, t1 + Duration::from_millis(1100)),
            Some(2)
        );

        // Large surplus from closing 20 windows (21 -> 1) trims immediately on
        // the closing frame down to `keep = 2` (so an idle dock releases its
        // buffers without needing a second redraw).
        len = 21;
        let t2 = t0 + Duration::from_secs(5);
        assert_eq!(trim.trim_len(len, 1, t2), Some(2));
        // Closing 10 windows (11 -> 0) likewise trims immediately down to 2.
        assert_eq!(trim.trim_len(11, 0, t2 + Duration::from_millis(16)), Some(2));
    }
}
