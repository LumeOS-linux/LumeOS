//! For trials of the way where there is no compositor and no encoder (feature `replay`, never in
//! what is installed): the frames of an H.264 file, over and over, each filled up to
//! the size a busy screen would have, and taken one by one when the way has room, as the real ones.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::info;

use crate::encoder::EncodedUnit;
use crate::pace::Pace;

/// Where each NAL unit begins (its start code) and its type.
fn nals(stream: &[u8]) -> Vec<(usize, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            let from = if i > 0 && stream[i - 1] == 0 { i - 1 } else { i };
            out.push((from, stream[i + 3] & 0x1f));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// The stream as pictures, one slice each; what comes before a slice goes with it.
fn pictures(stream: &[u8]) -> Vec<(Vec<u8>, bool)> {
    let nals = nals(stream);
    let mut out = Vec::new();
    let mut from = 0;
    for (n, (_, kind)) in nals.iter().enumerate() {
        if matches!(kind, 1 | 5) {
            let to = nals.get(n + 1).map_or(stream.len(), |(at, _)| *at);
            out.push((stream[from..to].to_vec(), *kind == 5));
            from = to;
        }
    }
    out
}

/// `size`: of a frame at the finest; each coarser step takes a third off.
pub fn run(file: &Path, size: usize, au_tx: mpsc::Sender<EncodedUnit>, stop: Arc<AtomicBool>, pace: Option<Arc<Pace>>) {
    let all = pictures(&std::fs::read(file).expect("the file to replay"));
    assert!(all.first().is_some_and(|(_, key)| *key), "it begins with a keyframe");
    info!(frames = all.len(), size, "replaying");
    let began = Instant::now();
    let mut said = Instant::now();
    for (picture, is_keyframe) in all.iter().cycle() {
        let free = match &pace {
            Some(pace) => pace.wait(&stop),
            None => {
                std::thread::sleep(Duration::from_millis(16));
                !stop.load(Ordering::Relaxed)
            }
        };
        if !free {
            return;
        }
        let mut data = picture.clone();
        let coarse = pace.as_ref().map_or(0, |p| p.coarse());
        let whole = size * 2usize.pow(coarse) / 3usize.pow(coarse);
        if data.len() + 6 < whole {
            // Filler data: a decoder skips it.
            data.extend([0, 0, 0, 1, 12]);
            data.resize(whole - 1, 0xff);
            data.push(0x80);
        }
        if let Some(pace) = &pace {
            pace.sending(data.len());
            if said.elapsed() >= Duration::from_secs(1) {
                info!(kbps = pace.kbps(), coarse, "replay pace");
                said = Instant::now();
            }
        }
        let unit = EncodedUnit { data, is_keyframe: *is_keyframe, pts_us: began.elapsed().as_micros() as u64 };
        if au_tx.blocking_send(unit).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_has_what_comes_before_its_slice() {
        let s = [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 9, 0, 0, 1, 0x65, 1, 2, 0, 0, 0, 1, 0x41, 3];
        let p = pictures(&s);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].0.as_slice(), p[0].1), (&s[..18], true));
        assert_eq!((p[1].0.as_slice(), p[1].1), (&s[18..], false));
    }
}
