//! Linux side of the video pipeline.
//!
//! Capture, colour conversion, scaling and NVENC/VA encoding all run inside the recorder's single
//! GStreamer pipeline (`capturable/portal.rs`), so frames stay on the GPU and only compressed
//! access units reach Rust. This file just turns those into the same fMP4 stream Windows sends.

use std::time::Instant;

use tracing::warn;

use super::mux::{Codec, Fmp4Muxer};

/// One encoded access unit in Annex-B form, straight from the encoder.
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub keyframe: bool,
    pub codec: Codec,
}

/// What the recorder's pipeline has to produce. Any change rebuilds the pipeline.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EncodeParams {
    pub hevc: bool,
    pub usb_link: bool,
    pub max_width: usize,
    pub max_height: usize,
    /// Capture rate cap; 0 = as fast as the compositor delivers.
    pub fps: u32,
}

pub struct VideoEncoder {
    width: usize,
    height: usize,
    codec: Codec,
    write_data: Box<dyn FnMut(&[u8])>,
    start_time: Instant,
    last_pts_ms: Option<u64>,
    muxer: Fmp4Muxer,
    init_sent: bool,
}

impl VideoEncoder {
    /// `first` must be a keyframe: the init segment is built from its in-band parameter sets.
    pub fn new(first: &EncodedFrame, write_data: impl FnMut(&[u8]) + 'static) -> Box<Self> {
        Box::new(Self {
            width: first.width,
            height: first.height,
            codec: first.codec,
            write_data: Box::new(write_data),
            start_time: Instant::now(),
            last_pts_ms: None,
            muxer: Fmp4Muxer::new(first.codec, first.width as u16, first.height as u16),
            init_sent: false,
        })
    }

    pub fn push(&mut self, frame: &EncodedFrame) {
        if !self.init_sent {
            match self.muxer.init_segment(&frame.data) {
                Ok(segment) => {
                    (self.write_data)(&segment);
                    self.init_sent = true;
                }
                Err(e) => {
                    warn!("Cannot build the MP4 init segment: {e}");
                    return;
                }
            }
        }
        // Wall-clock ms forced strictly increasing, same rule as the Windows path: duplicate
        // timestamps make the client silently replace a fragment, which shows as stutter.
        let now_ms = self.start_time.elapsed().as_millis() as u64;
        let pts_ms = self.last_pts_ms.map_or(now_ms, |prev| now_ms.max(prev + 1));
        self.last_pts_ms = Some(pts_ms);
        let fragment = self.muxer.fragment(&frame.data, pts_ms, frame.keyframe);
        if !fragment.is_empty() {
            (self.write_data)(&fragment);
        }
    }

    pub fn matches(&self, frame: &EncodedFrame) -> bool {
        self.width == frame.width && self.height == frame.height && self.codec == frame.codec
    }
}
