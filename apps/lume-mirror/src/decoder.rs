//! H.265 or H.264 to pictures on the screen, on the GPU where there is a
//! decoder for it (VA-API, NVIDIA), else on the CPU. Nothing waits in it: a
//! picture is shown as it comes, and one that is late gives way to the next.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use gstreamer_video as gst_video;

use crate::link::Codec;
use crate::screen::{Layout, Screen};

/// Decoders of a codec, the best first, and whether they are the GPU's.
fn decoders(codec: Codec) -> &'static [(&'static str, bool)] {
    match codec {
        Codec::H265 => &[("vah265dec", true), ("nvh265dec", true), ("avdec_h265", false)],
        Codec::H264 => &[("vah264dec", true), ("nvh264dec", true), ("avdec_h264", false), ("openh264dec", false)],
    }
}

fn decoder(codec: Codec, on_cpu: bool) -> Option<(&'static str, bool)> {
    decoders(codec).iter().copied().find(|(name, gpu)| !(on_cpu && *gpu) && works(name))
}

/// What to read with when the decoder of `codec`, the GPU's or the CPU's, can do
/// no more: the CPU's, then the plain codec, which has more of them.
pub fn next(codec: Codec, on_cpu: bool, has: impl Fn(Codec, bool) -> bool) -> Option<(Codec, bool)> {
    const ALL: [(Codec, bool); 4] =
        [(Codec::H265, false), (Codec::H265, true), (Codec::H264, false), (Codec::H264, true)];
    ALL.into_iter().skip_while(|way| *way != (codec, on_cpu)).skip(1).find(|(codec, on_cpu)| has(*codec, *on_cpu))
}

/// Whether there is a decoder of the GPU, or of the CPU.
pub fn has(codec: Codec, on_cpu: bool) -> bool {
    decoder(codec, on_cpu).is_some_and(|(_, gpu)| gpu != on_cpu)
}

/// Whether there is one, and what it needs: a driver may be broken, or gone.
fn works(name: &str) -> bool {
    let Ok(element) = gst::ElementFactory::make(name).build() else { return false };
    let works = element.set_state(gst::State::Ready).is_ok();
    let _ = element.set_state(gst::State::Null);
    works
}

/// The codec to ask the phone for: the denser one if the GPU reads it. On the
/// CPU, the lighter one.
pub fn preferred() -> Codec {
    match (decoder(Codec::H265, false), decoder(Codec::H264, false)) {
        (Some((_, true)), _) | (Some(_), None) => Codec::H265,
        _ => Codec::H264,
    }
}

pub struct Decoder {
    id: u64,
    pipeline: gst::Pipeline,
    source: AppSrc,
    codec: Codec,
    /// The codec's parameters, for the keyframe that comes next.
    config: Vec<u8>,
}

impl Decoder {
    /// `first` is called with the first picture on the screen, and `failed`,
    /// on one of its threads, when no other one comes.
    pub fn new(
        id: u64,
        codec: Codec,
        on_cpu: bool,
        screen: &Screen,
        first: impl FnOnce() + Send + 'static,
        failed: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<Decoder, String> {
        let (name, _) = decoder(codec, on_cpu).ok_or("no decoder for the phone's video")?;
        let parser = match codec {
            Codec::H264 => "h264parse",
            Codec::H265 => "h265parse",
        };
        // VA's own converter keeps the picture on the GPU. The rest goes by memory.
        let on_gpu = name.starts_with("va");
        let convert = if on_gpu { "vapostproc" } else { "videoconvert n-threads=2" };
        let text = format!(
            "appsrc name=in is-live=true format=time ! {parser} ! {name} name=dec ! {convert} ! \
             appsink name=out sync=false max-buffers=1 drop=true enable-last-sample=false"
        );
        let pipeline = gst::parse::launch(&text)
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "no pipeline")?;
        let named = |name: &str| pipeline.by_name(name).ok_or_else(|| format!("no {name}"));
        let dec = named("dec")?;
        // libav decodes a picture per thread, which is as many pictures late.
        if dec.has_property("max-threads") {
            dec.set_property("max-threads", 1i32);
        }
        if codec == Codec::H264 && dec.has_property("compliance") {
            dec.set_property_from_str("compliance", "flexible");
        }
        let source = named("in")?.downcast::<AppSrc>().map_err(|_| "no appsrc")?;
        let media = match codec {
            Codec::H264 => "video/x-h264",
            Codec::H265 => "video/x-h265",
        };
        source.set_caps(Some(
            &gst::Caps::builder(media).field("stream-format", "byte-stream").field("alignment", "au").build(),
        ));

        let sink = named("out")?.downcast::<AppSink>().map_err(|_| "no appsink")?;
        sink.set_caps(Some(&if on_gpu { wanted_caps(&screen.modifiers(), &written_by(convert)) } else { in_memory() }));
        // The converter asks whether we read where the planes of a dmabuf are, and
        // gives none to who does not say so. appsink says nothing.
        let pad = sink.static_pad("sink").ok_or("no sink pad")?;
        pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, |_, info| match info.query_mut().map(gst::QueryRef::view_mut) {
            Some(gst::QueryViewMut::Allocation(query)) => {
                query.add_allocation_meta::<gst_video::VideoMeta>(None);
                gst::PadProbeReturn::Handled
            }
            _ => gst::PadProbeReturn::Ok,
        });
        let shows = screen.clone();
        let mut first = Some(first);
        let mut layout: Option<(gst::Caps, Layout)> = None;
        sink.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let caps = sample.caps().ok_or(gst::FlowError::NotNegotiated)?;
                    if layout.as_ref().is_none_or(|(known, _)| known.as_ref() != caps) {
                        // Other buffers come with it.
                        shows.forget();
                        log::info!("picture: {caps}");
                        let read = layout_of(caps).ok_or(gst::FlowError::NotNegotiated)?;
                        layout = Some((caps.to_owned(), read));
                    }
                    let (_, layout) = layout.as_ref().ok_or(gst::FlowError::NotNegotiated)?;
                    if let Err(e) = shows.show(&sample, layout) {
                        log::warn!("the picture could not be shown: {e}");
                        return Err(gst::FlowError::Error);
                    }
                    if let Some(first) = first.take() {
                        first();
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // A picture that could not be shown is one, too: the elements before it say so.
        let bus = pipeline.bus().ok_or("no bus")?;
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(e) = message.view() {
                failed(format!("{name}: {} ({:?})", e.error(), e.debug()));
            }
            gst::BusSyncReply::Drop
        });
        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(format!("{name}: {e}"));
        }
        log::info!("decoding with {name}");
        Ok(Decoder { id, pipeline, source, codec, config: Vec::new() })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    pub fn configure(&mut self, config: Vec<u8>) {
        self.config = config;
    }

    pub fn decode(&mut self, key: bool, data: &[u8]) {
        // An access unit delimiter in front of each: the parser lets go of a
        // picture at once instead of with the next one.
        let delimiter: &[u8] = match self.codec {
            Codec::H264 => &[0, 0, 0, 1, 0x09, 0x30],
            Codec::H265 => &[0, 0, 0, 1, 0x46, 0x01, 0x50],
        };
        let config = if key { self.config.as_slice() } else { &[] };
        let unit = [delimiter, config, data].concat();
        // One that takes no more has said why.
        let _ = self.source.push_buffer(gst::Buffer::from_mut_slice(unit));
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// What the element `name` can give.
fn written_by(name: &str) -> gst::Caps {
    let factory = gst::ElementFactory::find(name);
    let mut all = gst::Caps::new_empty();
    for pad in factory.iter().flat_map(|f| f.static_pad_templates()) {
        if pad.direction() == gst::PadDirection::Src {
            all.merge(pad.caps());
        }
    }
    all
}

fn in_memory() -> gst::Caps {
    gst::Caps::builder("video/x-raw").field("format", "BGRx").build()
}

/// XRGB in a layout the compositor takes and the converter writes (`written`),
/// or in memory if there is none. Never both: the converter would rather have
/// the memory, and copy each picture.
fn wanted_caps(modifiers: &[u64], written: &gst::Caps) -> gst::Caps {
    // Intel's converter only writes the one with an alpha, which is the same
    // memory: it is shown as the other, and nobody looks at the alpha. The
    // linear layout is every GPU's: it could come from one the compositor
    // cannot read, which would be the end of us.
    let tiled = || modifiers.iter().filter(|m| **m != 0);
    let layouts = ["XR24", "AR24"].iter().flat_map(|f| tiled().map(move |m| format!("{f}:0x{m:016x}")));
    let layouts = gst::List::new(layouts);
    if layouts.is_empty() {
        return in_memory();
    }
    let on_gpu = gst::Caps::builder("video/x-raw")
        .features(["memory:DMABuf"])
        .field("format", "DMA_DRM")
        .field("drm-format", layouts)
        .build();
    if on_gpu.can_intersect(written) { on_gpu } else { in_memory() }
}

fn layout_of(caps: &gst::CapsRef) -> Option<Layout> {
    if let Ok(info) = gst_video::VideoInfoDmaDrm::from_caps(caps) {
        return Some(Layout {
            width: info.width() as i32,
            height: info.height() as i32,
            modifier: Some(info.modifier()),
        });
    }
    let info = gst_video::VideoInfo::from_caps(caps).ok()?;
    Some(Layout { width: info.width() as i32, height: info.height() as i32, modifier: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_decoder_is_tried_until_there_is_none() {
        use Codec::{H264, H265};
        let all = |_, _| true;
        assert_eq!(next(H265, false, all), Some((H265, true)));
        assert_eq!(next(H265, true, all), Some((H264, false)));
        assert_eq!(next(H264, false, all), Some((H264, true)));
        assert_eq!(next(H264, true, all), None);
        // No libav, but openh264: the plain codec at once.
        let no_libav = |codec, on_cpu| !(codec == H265 && on_cpu);
        assert_eq!(next(H265, false, no_libav), Some((H264, false)));
        assert_eq!(next(H265, false, |codec, on_cpu| codec == H264 && on_cpu), Some((H264, true)));
        assert_eq!(next(H265, false, |_, _| false), None);
    }

    #[test]
    fn a_picture_stays_on_the_gpu_if_both_ends_know_its_layout() {
        gst::init().unwrap();
        let writes = |layout: &str| {
            let on_gpu = gst::Caps::builder("video/x-raw").features(["memory:DMABuf"]).field("format", "DMA_DRM");
            let mut caps = on_gpu.field("drm-format", layout).build();
            caps.merge(in_memory());
            caps
        };
        let (tiled, intel) = (0x0100_0000_0000_0002, writes("AR24:0x0100000000000002"));
        assert!(wanted_caps(&[0, tiled], &intel).to_string().contains("AR24:0x0100000000000002"));
        assert_eq!(wanted_caps(&[0, 0x0300_0000_0000_0001], &intel), in_memory());
        // Linear may be another GPU's.
        assert_eq!(wanted_caps(&[0], &writes("XR24")), in_memory());
        assert_eq!(wanted_caps(&[], &intel), in_memory());
    }
}
