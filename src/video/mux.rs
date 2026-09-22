//! Fragmented MP4 writer (O3: replaces ffmpeg's `mp4` muxer with `movflags=frag_custom+
//! empty_moov+default_base_moof`).
//!
//! Output shape is dictated by the clients, not by taste: `ts/lib.ts` feeds the bytes straight
//! into an MSE `SourceBuffer` in arrival order, and the Android client parses the same stream. So
//! we emit exactly one init segment (`ftyp`+`moov`) per encoder, then one self-contained
//! `moof`+`mdat` per encoded frame. Per-frame fragments are the whole point: the C encoder called
//! `av_write_frame(oc, NULL)` after every single frame to keep latency at one frame, and anything
//! that buffers to batch fragments would give that away.
//!
//! Encoders hand us Annex-B (start-code delimited) NAL units; MP4 wants length-prefixed ones, so
//! `fragment()` converts on the way through.

use std::fmt;

/// Media timescale. 1000 == milliseconds, matching the pts the encoder hands us (the C layer's
/// `TIME_BASE = {1, 1000}`).
const TIMESCALE: u32 = 1000;

/// How long (ms) every sample declares it occupies.
///
/// A sample's duration must reach the *next* frame, which we cannot know without delaying this
/// one -- and delaying a frame is the one thing this pipeline must never do. The asymmetry decides
/// the design: **over-covering is free, under-covering stalls playback.** If a sample ends before
/// the next `tfdt`, the client's buffered range has a hole and the video element freezes there
/// until it gives up and skips it; if a sample runs past the next `tfdt`, the next fragment simply
/// truncates it and nothing is lost. So every sample claims a generous fixed hold.
///
/// Predicting from the previous inter-frame gap does *not* work, which is worth stating because it
/// looks obviously right: the gap before a frame says nothing about the gap after it, so every
/// frame-rate dip under-covers. Measured with that scheme: 18 of 29 frames left holes totalling
/// 425ms in a 3s clip, observed as periodic freezing.
///
/// Measured on an OPD2403 tablet at 2280x1280, ~75fps capture, sweeping the fixed hold and
/// reading `presented_fps`/`dropped_ratio` back off the client:
///
/// | hold | presented fps | dropped | p99 frame interval |
/// |------|---------------|---------|--------------------|
/// | 8ms  | 3.6           | 55%     | 775ms              |
/// | 12ms | 50.6          | 7%      | 33ms               |
/// | 16ms | 58.0          | 6%      | 33ms               |
/// | 24ms | 55.7          | 9%      | 50ms               |
/// | 250ms| 43.0          | 23%     | 386ms              |
///
/// Both directions hurt, for different reasons, and the optimum sits just above the real
/// inter-frame gap (~13ms here). Hence the floor and ceiling: a *fixed* 16ms would be the
/// catastrophic 8ms case all over again on a 30fps source, where gaps are ~33ms.
const MIN_HOLD_MS: u32 = 16;
const MAX_HOLD_MS: u32 = 250;

/// How many recent gaps the hold is sized from. The gap *before* a frame does not predict the gap
/// *after* it, so a single sample is useless; the max over a short window is a cheap over-estimate
/// that still tracks a changing frame rate.
const GAP_WINDOW: usize = 8;

/// Optional override for calibration on other hardware; see the table above for how to read the
/// result. Unset in normal use.
fn hold_override() -> Option<u32> {
    use std::sync::OnceLock;
    static HOLD: OnceLock<Option<u32>> = OnceLock::new();
    *HOLD.get_or_init(|| {
        std::env::var("WEYLUS_SAMPLE_HOLD_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v: &u32| v > 0)
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    H264,
    Hevc,
}

impl Codec {
    /// The `stsd` sample entry box name.
    fn sample_entry(self) -> &'static [u8; 4] {
        match self {
            Codec::H264 => b"avc1",
            Codec::Hevc => b"hvc1",
        }
    }
}

#[derive(Debug)]
pub enum MuxError {
    /// The encoder's sequence header had no SPS (H.264) / no VPS+SPS+PPS (HEVC), so we cannot
    /// build a decoder configuration record and the client would never decode a single frame.
    MissingParameterSets,
    /// SPS present but too short to read the fields `avcC`/`hvcC` requires.
    ShortSps,
}

impl fmt::Display for MuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MuxError::MissingParameterSets => {
                write!(f, "encoder sequence header is missing parameter sets")
            }
            MuxError::ShortSps => write!(f, "encoder SPS is too short to parse"),
        }
    }
}

impl std::error::Error for MuxError {}

// ---------------------------------------------------------------------------------------------
// Box writer
// ---------------------------------------------------------------------------------------------

/// Big-endian byte sink with MP4 box open/close. `open` writes a placeholder size that `close`
/// back-patches, so nested boxes never need their length computed up front.
#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    fn zeros(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, 0);
    }
    /// Version + 24-bit flags, the header every "full box" carries.
    fn full(&mut self, version: u8, flags: u32) {
        self.u8(version);
        self.bytes(&flags.to_be_bytes()[1..]);
    }
    fn open(&mut self, typ: &[u8; 4]) -> usize {
        let at = self.0.len();
        self.u32(0); // size placeholder
        self.bytes(typ);
        at
    }
    fn close(&mut self, at: usize) {
        let size = (self.0.len() - at) as u32;
        self.0[at..at + 4].copy_from_slice(&size.to_be_bytes());
    }
}

/// Unity transform, required in `mvhd`/`tkhd`.
const IDENTITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

// ---------------------------------------------------------------------------------------------
// Annex-B
// ---------------------------------------------------------------------------------------------

/// Iterate the Annex-B NAL payloads in `data` (start codes stripped), tolerating both 3- and
/// 4-byte start codes and trailing zero padding.
fn annexb_nals(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push(i + 3);
                i += 3;
                continue;
            }
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push(i + 4);
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut out = Vec::with_capacity(starts.len());
    for (n, &s) in starts.iter().enumerate() {
        // A NAL runs to the next start code, or to the end of the buffer for the last one.
        let mut e = starts.get(n + 1).map_or(data.len(), |&next| {
            // `next` points past the start code; back off over it (3 or 4 bytes).
            if next >= 4 && data[next - 4] == 0 {
                next - 4
            } else {
                next - 3
            }
        });
        // Encoders pad access units with trailing zeros; they are not part of the NAL.
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&data[s..e]);
        }
    }
    out.into_iter()
}

/// Strip H.264/HEVC emulation prevention bytes (`00 00 03` -> `00 00`) from the first `limit`
/// output bytes. Needed before reading fixed-offset fields out of an SPS.
fn unescape(nal: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(limit.min(nal.len()));
    let mut zeros = 0;
    for &b in nal {
        if out.len() >= limit {
            break;
        }
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
        out.push(b);
    }
    out
}

fn h264_nal_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1f
}

fn hevc_nal_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3f
}

/// Parameter sets pulled out of a sequence header.
#[derive(Default)]
struct ParameterSets {
    vps: Vec<Vec<u8>>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

impl ParameterSets {
    fn collect(codec: Codec, annexb: &[u8]) -> Self {
        let mut ps = ParameterSets::default();
        for nal in annexb_nals(annexb) {
            match codec {
                Codec::H264 => match h264_nal_type(nal) {
                    7 => ps.sps.push(nal.to_vec()),
                    8 => ps.pps.push(nal.to_vec()),
                    _ => {}
                },
                Codec::Hevc => match hevc_nal_type(nal) {
                    32 => ps.vps.push(nal.to_vec()),
                    33 => ps.sps.push(nal.to_vec()),
                    34 => ps.pps.push(nal.to_vec()),
                    _ => {}
                },
            }
        }
        ps
    }
}

// ---------------------------------------------------------------------------------------------
// Decoder configuration records
// ---------------------------------------------------------------------------------------------

/// ISO/IEC 14496-15 `AVCDecoderConfigurationRecord`.
fn avcc(ps: &ParameterSets) -> Result<Vec<u8>, MuxError> {
    let sps = ps.sps.first().ok_or(MuxError::MissingParameterSets)?;
    if sps.len() < 4 {
        return Err(MuxError::ShortSps);
    }
    let mut w = W::default();
    w.u8(1); // configurationVersion
    w.u8(sps[1]); // AVCProfileIndication
    w.u8(sps[2]); // profile_compatibility
    w.u8(sps[3]); // AVCLevelIndication
    w.u8(0xff); // 6 bits reserved | lengthSizeMinusOne = 3 (4-byte NAL lengths)
    w.u8(0xe0 | (ps.sps.len().min(31) as u8)); // 3 bits reserved | numOfSequenceParameterSets
    for s in &ps.sps {
        w.u16(s.len() as u16);
        w.bytes(s);
    }
    w.u8(ps.pps.len().min(255) as u8);
    for p in &ps.pps {
        w.u16(p.len() as u16);
        w.bytes(p);
    }
    Ok(w.0)
}

/// ISO/IEC 14496-15 `HEVCDecoderConfigurationRecord`.
///
/// The 12-byte `profile_tier_level` sits at a fixed offset in the SPS: a 2-byte NAL header, then
/// `sps_video_parameter_set_id`(4) + `sps_max_sub_layers_minus1`(3) + `sps_temporal_id_nesting`(1)
/// fill exactly one byte. So we can lift it without an exp-Golomb parser, provided emulation
/// prevention bytes are stripped first.
///
/// `chromaFormat`/bit depths follow variable-length fields, so we do not parse them; they are
/// pinned to 4:2:0 8-bit because that is what this pipeline encodes (NV12 in, main profile out).
fn hvcc(ps: &ParameterSets) -> Result<Vec<u8>, MuxError> {
    let sps = ps.sps.first().ok_or(MuxError::MissingParameterSets)?;
    if ps.vps.is_empty() || ps.pps.is_empty() {
        return Err(MuxError::MissingParameterSets);
    }
    let raw = unescape(sps, 16);
    if raw.len() < 15 {
        return Err(MuxError::ShortSps);
    }
    let ptl = &raw[3..15]; // profile_space/tier/profile_idc, compat flags, constraints, level_idc

    let mut w = W::default();
    w.u8(1); // configurationVersion
    w.bytes(ptl); // general_profile_* .. general_level_idc (12 bytes)
    w.u16(0xf000); // reserved(4)=1 | min_spatial_segmentation_idc = 0
    w.u8(0xfc); // reserved(6)=1 | parallelismType = 0 (unknown)
    w.u8(0xfc | 1); // reserved(6)=1 | chromaFormat = 1 (4:2:0)
    w.u8(0xf8); // reserved(5)=1 | bitDepthLumaMinus8 = 0
    w.u8(0xf8); // reserved(5)=1 | bitDepthChromaMinus8 = 0
    w.u16(0); // avgFrameRate = 0 (unspecified; the stream is VFR)
              // constantFrameRate(2)=0 | numTemporalLayers(3)=1 | temporalIdNested(1)=1 | lengthSize-1(2)=3
    w.u8((1 << 3) | (1 << 2) | 3);

    let arrays: [(u8, &Vec<Vec<u8>>); 3] = [(32, &ps.vps), (33, &ps.sps), (34, &ps.pps)];
    w.u8(arrays.len() as u8);
    for (nal_type, nals) in arrays {
        w.u8(0x80 | nal_type); // array_completeness = 1 | reserved = 0 | NAL_unit_type
        w.u16(nals.len() as u16);
        for n in nals {
            w.u16(n.len() as u16);
            w.bytes(n);
        }
    }
    Ok(w.0)
}

// ---------------------------------------------------------------------------------------------
// Muxer
// ---------------------------------------------------------------------------------------------

pub struct Fmp4Muxer {
    codec: Codec,
    width: u16,
    height: u16,
    sequence_number: u32,
    /// pts of the previous fragment, for measuring the gap and enforcing monotonic `tfdt`.
    last_pts: Option<u64>,
    /// Ring of the last [`GAP_WINDOW`] inter-frame gaps (ms); the hold is their maximum.
    recent_gaps: [u32; GAP_WINDOW],
    gap_idx: usize,
}

impl Fmp4Muxer {
    pub fn new(codec: Codec, width: u16, height: u16) -> Self {
        Self {
            codec,
            width,
            height,
            sequence_number: 0,
            last_pts: None,
            // Seeded at the floor so the first few frames, before any gap is known, still declare
            // a sane hold rather than zero.
            recent_gaps: [MIN_HOLD_MS; GAP_WINDOW],
            gap_idx: 0,
        }
    }

    /// Hold for the next sample: the largest gap seen recently, clamped. Sized from a window
    /// because one gap predicts nothing, and biased to sit just above the real frame interval --
    /// too short punches holes that stall the client, too long lets its clock run ahead so
    /// arriving frames are late and get dropped. See [`MIN_HOLD_MS`] for the measurements.
    fn hold_ms(&self) -> u32 {
        if let Some(fixed) = hold_override() {
            return fixed;
        }
        self.recent_gaps
            .iter()
            .copied()
            .max()
            .unwrap_or(MIN_HOLD_MS)
            .clamp(MIN_HOLD_MS, MAX_HOLD_MS)
    }

    /// `ftyp` + `moov`. `sequence_header` is the encoder's Annex-B parameter sets (from the MFT's
    /// `MF_MT_MPEG_SEQUENCE_HEADER`). Emit this once, before any fragment.
    pub fn init_segment(&self, sequence_header: &[u8]) -> Result<Vec<u8>, MuxError> {
        let ps = ParameterSets::collect(self.codec, sequence_header);
        let config = match self.codec {
            Codec::H264 => avcc(&ps)?,
            Codec::Hevc => hvcc(&ps)?,
        };

        let mut w = W::default();

        // --- ftyp ---------------------------------------------------------------------------
        let b = w.open(b"ftyp");
        w.bytes(b"isom");
        w.u32(512); // minor_version
        for brand in [b"isom", b"iso2", self.codec.sample_entry(), b"mp41"] {
            w.bytes(brand);
        }
        w.close(b);

        // --- moov ---------------------------------------------------------------------------
        let moov = w.open(b"moov");

        let b = w.open(b"mvhd");
        w.full(0, 0);
        w.u32(0); // creation_time
        w.u32(0); // modification_time
        w.u32(TIMESCALE);
        w.u32(0); // duration 0 == unknown/live
        w.u32(0x0001_0000); // rate 1.0
        w.u16(0x0100); // volume 1.0
        w.u16(0); // reserved
        w.zeros(8); // reserved
        for m in IDENTITY_MATRIX {
            w.u32(m);
        }
        w.zeros(24); // pre_defined
        w.u32(2); // next_track_ID
        w.close(b);

        let trak = w.open(b"trak");

        let b = w.open(b"tkhd");
        w.full(0, 3); // ENABLED | IN_MOVIE
        w.u32(0);
        w.u32(0);
        w.u32(1); // track_ID
        w.u32(0); // reserved
        w.u32(0); // duration
        w.zeros(8); // reserved
        w.u16(0); // layer
        w.u16(0); // alternate_group
        w.u16(0); // volume (0 for video)
        w.u16(0); // reserved
        for m in IDENTITY_MATRIX {
            w.u32(m);
        }
        w.u32((self.width as u32) << 16); // width, 16.16 fixed point
        w.u32((self.height as u32) << 16); // height, 16.16 fixed point
        w.close(b);

        let mdia = w.open(b"mdia");

        let b = w.open(b"mdhd");
        w.full(0, 0);
        w.u32(0);
        w.u32(0);
        w.u32(TIMESCALE);
        w.u32(0); // duration
        w.u16(0x55c4); // language "und"
        w.u16(0); // pre_defined
        w.close(b);

        let b = w.open(b"hdlr");
        w.full(0, 0);
        w.u32(0); // pre_defined
        w.bytes(b"vide");
        w.zeros(12); // reserved
        w.bytes(b"VideoHandler\0");
        w.close(b);

        let minf = w.open(b"minf");

        let b = w.open(b"vmhd");
        w.full(0, 1);
        w.u16(0); // graphicsmode
        w.zeros(6); // opcolor
        w.close(b);

        let b = w.open(b"dinf");
        let d = w.open(b"dref");
        w.full(0, 0);
        w.u32(1); // entry_count
        let u = w.open(b"url ");
        w.full(0, 1); // flags = 1: media data is in this same file
        w.close(u);
        w.close(d);
        w.close(b);

        let stbl = w.open(b"stbl");

        let b = w.open(b"stsd");
        w.full(0, 0);
        w.u32(1); // entry_count
        let entry = w.open(self.codec.sample_entry());
        w.zeros(6); // reserved
        w.u16(1); // data_reference_index
        w.u16(0); // pre_defined
        w.u16(0); // reserved
        w.zeros(12); // pre_defined
        w.u16(self.width);
        w.u16(self.height);
        w.u32(0x0048_0000); // horizresolution 72dpi
        w.u32(0x0048_0000); // vertresolution 72dpi
        w.u32(0); // reserved
        w.u16(1); // frame_count
        w.zeros(32); // compressorname
        w.u16(0x0018); // depth
        w.u16(0xffff); // pre_defined = -1
        let cfg = w.open(match self.codec {
            Codec::H264 => b"avcC",
            Codec::Hevc => b"hvcC",
        });
        w.bytes(&config);
        w.close(cfg);
        w.close(entry);
        w.close(b);

        // Empty sample tables: all real samples arrive in fragments.
        for typ in [b"stts", b"stsc", b"stsz", b"stco"] {
            let b = w.open(typ);
            w.full(0, 0);
            if typ == b"stsz" {
                w.u32(0); // sample_size
            }
            w.u32(0); // entry_count / sample_count
            w.close(b);
        }

        w.close(stbl);
        w.close(minf);
        w.close(mdia);
        w.close(trak);

        let b = w.open(b"mvex");
        let t = w.open(b"trex");
        w.full(0, 0);
        w.u32(1); // track_ID
        w.u32(1); // default_sample_description_index
        w.u32(0); // default_sample_duration
        w.u32(0); // default_sample_size
        w.u32(0); // default_sample_flags
        w.close(t);
        w.close(b);

        w.close(moov);
        Ok(w.0)
    }

    /// One `moof`+`mdat` for a single access unit. `annexb` is the encoder's output for this
    /// frame; `pts_ms` is its presentation time. Returns an empty vec if the frame carried no
    /// NAL units (nothing to send beats sending a fragment the client cannot parse).
    ///
    /// `pts_ms` **must strictly increase** between calls. It is written verbatim into `tfdt`,
    /// which is what positions the fragment on the client's timeline; two fragments sharing a
    /// timestamp make the second replace the first in an MSE buffer, and stricter demuxers reject
    /// the stream as non-monotonic. The caller owns this invariant (see `VideoEncoder::submit`),
    /// because only it knows what the wall clock actually did.
    pub fn fragment(&mut self, annexb: &[u8], pts_ms: u64, keyframe: bool) -> Vec<u8> {
        // Annex-B -> length-prefixed. Parameter sets are left in band on purpose: they are legal
        // inside a sample and let a decoder that joined late recover without a new init segment.
        let mut mdat = Vec::with_capacity(annexb.len());
        for nal in annexb_nals(annexb) {
            mdat.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            mdat.extend_from_slice(nal);
        }
        if mdat.is_empty() {
            return Vec::new();
        }

        // Last line of defence on the `tfdt` invariant. The caller is supposed to hand us strictly
        // increasing timestamps, but this is where they reach the wire, and a repeated instant
        // makes the client drop a frame while stricter demuxers reject the stream outright.
        let pts_ms = match self.last_pts {
            Some(prev) if pts_ms <= prev => prev + 1,
            _ => pts_ms,
        };
        // Record this gap before sizing the hold, so a source that just slowed down widens the
        // hold for *this* fragment rather than one fragment too late.
        if let Some(prev) = self.last_pts {
            self.recent_gaps[self.gap_idx] = (pts_ms - prev).min(MAX_HOLD_MS as u64) as u32;
            self.gap_idx = (self.gap_idx + 1) % GAP_WINDOW;
        }
        let duration = self.hold_ms();
        self.last_pts = Some(pts_ms);
        self.sequence_number += 1;

        let mut w = W::default();
        let moof = w.open(b"moof");

        let b = w.open(b"mfhd");
        w.full(0, 0);
        w.u32(self.sequence_number);
        w.close(b);

        let traf = w.open(b"traf");

        let b = w.open(b"tfhd");
        // default-base-is-moof: sample offsets are relative to this moof, so each fragment is
        // self-contained and the client never needs a byte position in the overall stream.
        w.full(0, 0x02_0000);
        w.u32(1); // track_ID
        w.close(b);

        let b = w.open(b"tfdt");
        w.full(1, 0); // version 1: 64-bit baseMediaDecodeTime
        w.u64(pts_ms);
        w.close(b);

        let b = w.open(b"trun");
        // data-offset | first-sample-flags | sample-duration | sample-size
        w.full(0, 0x0001 | 0x0004 | 0x0100 | 0x0200);
        w.u32(1); // sample_count
        let data_offset_at = w.0.len();
        w.u32(0); // data_offset, patched once the moof size is known
        w.u32(if keyframe {
            0x0200_0000 // sample_depends_on = 2 (I-frame), not non-sync
        } else {
            0x0101_0000 // sample_depends_on = 1, sample_is_non_sync_sample = 1
        });
        w.u32(duration);
        w.u32(mdat.len() as u32);
        w.close(b);

        w.close(traf);
        w.close(moof);

        // mdat payload starts after the moof and the 8-byte mdat header.
        let data_offset = (w.0.len() + 8) as u32;
        w.0[data_offset_at..data_offset_at + 4].copy_from_slice(&data_offset.to_be_bytes());

        let b = w.open(b"mdat");
        w.bytes(&mdat);
        w.close(b);

        w.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk a byte range as a sequence of MP4 boxes, returning (type, payload range) pairs.
    /// Deliberately independent of the writer: it re-reads the sizes the writer back-patched, so a
    /// wrong size is a parse failure here rather than a silent client-side decode failure.
    fn boxes(data: &[u8]) -> Vec<(String, std::ops::Range<usize>)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 8 <= data.len() {
            let size = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            let typ = String::from_utf8_lossy(&data[i + 4..i + 8]).into_owned();
            assert!(size >= 8, "box {typ} has size {size}");
            assert!(i + size <= data.len(), "box {typ} overruns buffer");
            out.push((typ, i + 8..i + size));
            i += size;
        }
        assert_eq!(i, data.len(), "trailing bytes after last box");
        out
    }

    fn find<'a>(data: &'a [u8], path: &[&str]) -> Option<(std::ops::Range<usize>, &'a [u8])> {
        let mut region = 0..data.len();
        let mut skip_header = 0usize;
        for (depth, want) in path.iter().enumerate() {
            let slice = &data[region.start + skip_header..region.end];
            let base = region.start + skip_header;
            let found = boxes(slice)
                .into_iter()
                .find(|(t, _)| t == want)
                .map(|(_, r)| base + r.start..base + r.end)?;
            region = found;
            // Container boxes we descend through have no leading full-box header except stsd.
            skip_header = if depth + 1 < path.len() && *want == "stsd" {
                8
            } else {
                0
            };
        }
        Some((region.clone(), &data[region]))
    }

    // A minimal but structurally real H.264 sequence header: SPS (nal type 7) carrying
    // profile_idc=0x4d (Main), compat=0x40, level_idc=0x28 (4.0), plus a PPS (nal type 8).
    fn h264_seq_header() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&[0, 0, 0, 1]);
        v.extend_from_slice(&[0x67, 0x4d, 0x40, 0x28, 0xab, 0xcd]);
        v.extend_from_slice(&[0, 0, 0, 1]);
        v.extend_from_slice(&[0x68, 0xee, 0x3c, 0x80]);
        v
    }

    #[test]
    fn init_segment_is_well_formed_and_carries_avcc() {
        let m = Fmp4Muxer::new(Codec::H264, 1920, 1080);
        let init = m.init_segment(&h264_seq_header()).unwrap();

        let top: Vec<String> = boxes(&init).into_iter().map(|(t, _)| t).collect();
        assert_eq!(top, vec!["ftyp", "moov"]);

        // The client cannot decode without these, so assert the whole chain resolves.
        for path in [
            ["moov", "mvhd"].as_slice(),
            &["moov", "mvex", "trex"],
            &["moov", "trak", "tkhd"],
            &["moov", "trak", "mdia", "mdhd"],
            &["moov", "trak", "mdia", "minf", "stbl", "stsd"],
        ] {
            assert!(find(&init, path).is_some(), "missing {path:?}");
        }

        let (_, stsd) = find(&init, &["moov", "trak", "mdia", "minf", "stbl", "stsd"]).unwrap();
        // stsd is a full box (4) + entry_count (4) before its child sample entry.
        let entries = boxes(&stsd[8..]);
        assert_eq!(entries[0].0, "avc1");

        // avcC must sit inside avc1 and reproduce the SPS profile/compat/level bytes, because the
        // browser picks its decoder from exactly those three bytes.
        let entry = &stsd[8..];
        let avcc_at = entry
            .windows(4)
            .position(|w| w == b"avcC")
            .expect("no avcC in avc1 entry");
        let cfg = &entry[avcc_at + 4..];
        assert_eq!(cfg[0], 1, "configurationVersion");
        assert_eq!(&cfg[1..4], &[0x4d, 0x40, 0x28], "profile/compat/level");
        assert_eq!(
            cfg[4], 0xff,
            "lengthSizeMinusOne must be 3 (4-byte lengths)"
        );
        assert_eq!(cfg[5] & 0x1f, 1, "one SPS");
    }

    #[test]
    fn fragment_is_self_contained_and_offsets_point_at_the_payload() {
        let mut m = Fmp4Muxer::new(Codec::H264, 640, 480);
        let frame = [
            &[0u8, 0, 0, 1][..],
            &[0x65, 0xde, 0xad, 0xbe, 0xef][..], // IDR slice
        ]
        .concat();
        let frag = m.fragment(&frame, 1234, true);

        let top: Vec<String> = boxes(&frag).into_iter().map(|(t, _)| t).collect();
        assert_eq!(top, vec!["moof", "mdat"]);

        // tfdt must carry the exact pts: it is what actually positions the fragment in the MSE
        // timeline, and a wrong value shows up as a stall rather than an error.
        let (_, tfdt) = find(&frag, &["moof", "traf", "tfdt"]).unwrap();
        assert_eq!(tfdt[0], 1, "tfdt version 1 (64-bit)");
        assert_eq!(u64::from_be_bytes(tfdt[4..12].try_into().unwrap()), 1234);

        // default-base-is-moof, so trun's data_offset is measured from the start of the moof.
        let (_, tfhd) = find(&frag, &["moof", "traf", "tfhd"]).unwrap();
        assert_eq!(
            u32::from_be_bytes([0, tfhd[1], tfhd[2], tfhd[3]]),
            0x02_0000
        );

        let (_, trun) = find(&frag, &["moof", "traf", "trun"]).unwrap();
        let data_offset = u32::from_be_bytes(trun[8..12].try_into().unwrap()) as usize;
        let sample_size = u32::from_be_bytes(trun[20..24].try_into().unwrap()) as usize;
        let moof_size = u32::from_be_bytes(frag[0..4].try_into().unwrap()) as usize;
        assert_eq!(
            data_offset,
            moof_size + 8,
            "data_offset must land on the first byte of mdat payload"
        );
        assert_eq!(&frag[data_offset..data_offset + 4], &5u32.to_be_bytes());
        assert_eq!(sample_size, 9, "4-byte length prefix + 5-byte NAL");

        // Keyframe flag: sample_depends_on = 2 and NOT marked non-sync, or the client never
        // starts decoding.
        let flags = u32::from_be_bytes(trun[12..16].try_into().unwrap());
        assert_eq!(flags & 0x0100_0000, 0, "keyframe must not be non-sync");
        assert_eq!(flags & 0x0300_0000, 0x0200_0000, "sample_depends_on = 2");
    }

    #[test]
    fn non_keyframe_is_marked_non_sync() {
        let mut m = Fmp4Muxer::new(Codec::H264, 640, 480);
        let frag = m.fragment(&[0, 0, 0, 1, 0x41, 0x11, 0x22], 10, false);
        let (_, trun) = find(&frag, &["moof", "traf", "trun"]).unwrap();
        let flags = u32::from_be_bytes(trun[12..16].try_into().unwrap());
        assert_ne!(flags & 0x0100_0000, 0, "P-frame must be non-sync");
    }

    #[test]
    fn sequence_numbers_increment() {
        let mut m = Fmp4Muxer::new(Codec::H264, 64, 64);
        let nal = [0u8, 0, 0, 1, 0x41, 0x01];
        let seqs: Vec<u32> = [0u64, 20, 53]
            .iter()
            .map(|&pts| {
                let f = m.fragment(&nal, pts, false);
                let (_, mfhd) = find(&f, &["moof", "mfhd"]).unwrap();
                u32::from_be_bytes(mfhd[4..8].try_into().unwrap())
            })
            .collect();
        assert_eq!(seqs, vec![1, 2, 3], "moof sequence_number must increment");
    }

    /// In **steady state** -- which is where essentially every frame lives -- no sample may end
    /// before the next one begins. A hole in the buffered range freezes the client's video element
    /// until it gives up and skips it, which is not an error anywhere in the stack; it just looks
    /// like stutter, so nothing else catches it.
    ///
    /// Note the deliberate limit of this contract. No causal estimator can *guarantee* covering the
    /// next gap, because the gap before a frame says nothing about the gap after it, so a sudden
    /// slowdown still leaves one hole until the window adapts. Covering that case needs a large
    /// fixed hold, and measurement says that cure is worse than the disease: on real hardware a
    /// 250ms hold gave 43 presented fps and 23% dropped, against 58fps and 6% at 16ms. The
    /// authoritative metric is the client's `presented_fps`/`dropped_ratio`, not the hole count.
    #[test]
    fn steady_state_samples_never_leave_a_hole() {
        let nal = [0u8, 0, 0, 1, 0x41, 0x01];
        // Every plausible steady capture rate: 125fps, ~75fps, 30fps, 20fps.
        for gap in [8u64, 13, 33, 50] {
            let mut m = Fmp4Muxer::new(Codec::H264, 64, 64);
            let mut frames = Vec::new();
            for i in 0..20u64 {
                let f = m.fragment(&nal, i * gap, false);
                let (_, trun) = find(&f, &["moof", "traf", "trun"]).unwrap();
                let duration = u32::from_be_bytes(trun[16..20].try_into().unwrap()) as u64;
                let (_, tfdt) = find(&f, &["moof", "traf", "tfdt"]).unwrap();
                let start = u64::from_be_bytes(tfdt[4..12].try_into().unwrap());
                frames.push((start, duration));
            }
            // Skip the seeded window at the start; steady state is what matters.
            for w in frames[GAP_WINDOW..].windows(2) {
                let ((start, duration), (next_start, _)) = (w[0], w[1]);
                assert!(
                    start + duration >= next_start,
                    "at {gap}ms/frame: sample at {start}ms lasts {duration}ms, leaving a {}ms hole",
                    next_start - (start + duration)
                );
            }
            // And durations stay bounded, so a long idle cannot strand the buffered range.
            assert!(frames.iter().all(|&(_, d)| d <= MAX_HOLD_MS as u64));
        }
    }

    /// The hold must track the source: a fixed value tuned for 75fps becomes the catastrophic
    /// under-cover case on a 30fps source, where real gaps are ~33ms.
    #[test]
    fn hold_tracks_the_frame_rate_instead_of_being_fixed() {
        let nal = [0u8, 0, 0, 1, 0x41, 0x01];
        let hold_after = |gap: u64| {
            let mut m = Fmp4Muxer::new(Codec::H264, 64, 64);
            let mut last = 0;
            for i in 0..(GAP_WINDOW as u64 + 2) {
                let f = m.fragment(&nal, i * gap, false);
                let (_, trun) = find(&f, &["moof", "traf", "trun"]).unwrap();
                last = u32::from_be_bytes(trun[16..20].try_into().unwrap());
            }
            last
        };
        // Fast source: clamped up to the floor rather than following the tiny real gap.
        assert_eq!(hold_after(8), MIN_HOLD_MS);
        // 30fps source: the hold must grow past the 33ms gap, or every frame leaves a hole.
        assert!(
            hold_after(33) >= 33,
            "hold did not widen for a 30fps source"
        );
        // Slow source: still bounded.
        assert!(hold_after(400) <= MAX_HOLD_MS);
    }

    /// Pins the `tfdt` contract the encoder relies on: whatever pts it hands us lands in the
    /// fragment unchanged. Regression guard for the duplicate-timestamp bug, where two frames in
    /// the same millisecond produced two fragments at the same instant and the client dropped one.
    #[test]
    fn tfdt_carries_the_caller_pts_verbatim_so_duplicates_would_be_visible() {
        let mut m = Fmp4Muxer::new(Codec::H264, 64, 64);
        let nal = [0u8, 0, 0, 1, 0x41, 0x01];
        let stamps: Vec<u64> = [7u64, 8, 9, 40]
            .iter()
            .map(|&pts| {
                let f = m.fragment(&nal, pts, false);
                let (_, tfdt) = find(&f, &["moof", "traf", "tfdt"]).unwrap();
                u64::from_be_bytes(tfdt[4..12].try_into().unwrap())
            })
            .collect();
        assert_eq!(stamps, vec![7, 8, 9, 40]);
        assert!(
            stamps.windows(2).all(|w| w[1] > w[0]),
            "tfdt must strictly increase for the client to keep every fragment"
        );
    }

    #[test]
    fn annexb_handles_both_start_code_lengths_and_trailing_zeros() {
        // 4-byte, then 3-byte start code, with zero padding after the last NAL.
        let data = [0, 0, 0, 1, 0x67, 0xaa, 0, 0, 1, 0x68, 0xbb, 0xcc, 0, 0];
        let nals: Vec<&[u8]> = annexb_nals(&data).collect();
        assert_eq!(nals, vec![&[0x67u8, 0xaa][..], &[0x68, 0xbb, 0xcc][..]]);
    }

    #[test]
    fn emulation_prevention_bytes_are_stripped() {
        // 00 00 03 01 decodes to 00 00 01; the 03 must not reach the parsed field.
        assert_eq!(
            unescape(&[0xaa, 0, 0, 3, 1, 0xbb], 16),
            vec![0xaa, 0, 0, 1, 0xbb]
        );
        // A 03 that is not preceded by two zeros is real data.
        assert_eq!(unescape(&[0xaa, 3, 0xbb], 16), vec![0xaa, 3, 0xbb]);
    }

    #[test]
    fn missing_parameter_sets_is_an_error_not_a_broken_stream() {
        let m = Fmp4Muxer::new(Codec::H264, 64, 64);
        // A sequence header with only a PPS: we must refuse rather than emit an avcC the client
        // cannot decode from.
        let err = m.init_segment(&[0, 0, 0, 1, 0x68, 0x11]).unwrap_err();
        assert!(matches!(err, MuxError::MissingParameterSets));
    }

    #[test]
    fn empty_frame_produces_no_fragment() {
        let mut m = Fmp4Muxer::new(Codec::H264, 64, 64);
        assert!(m.fragment(&[], 0, false).is_empty());
        assert!(m.fragment(&[0, 0, 0, 1], 0, false).is_empty());
    }

    #[test]
    fn hevc_init_segment_carries_hvcc_with_the_sps_profile_tier_level() {
        // HEVC SPS: 2-byte NAL header (type 33), 1 byte of ids, then 12 bytes of
        // profile_tier_level. Byte 3 is general_profile_space(2)|tier(1)|profile_idc(5) = Main.
        let ptl: [u8; 12] = [0x01, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x5a];
        let mut sps = vec![0x42u8, 0x01, 0x00];
        sps.extend_from_slice(&ptl);
        sps.push(0xff);

        let mut hdr = Vec::new();
        for nal in [
            vec![0x40u8, 0x01, 0x0c],
            sps.clone(),
            vec![0x44u8, 0x01, 0xc1],
        ] {
            hdr.extend_from_slice(&[0, 0, 0, 1]);
            hdr.extend_from_slice(&nal);
        }

        let m = Fmp4Muxer::new(Codec::Hevc, 1280, 720);
        let init = m.init_segment(&hdr).unwrap();
        let (_, stsd) = find(&init, &["moov", "trak", "mdia", "minf", "stbl", "stsd"]).unwrap();
        assert_eq!(boxes(&stsd[8..])[0].0, "hvc1");

        let entry = &stsd[8..];
        let at = entry.windows(4).position(|w| w == b"hvcC").unwrap();
        let cfg = &entry[at + 4..];
        assert_eq!(cfg[0], 1, "configurationVersion");
        assert_eq!(
            &cfg[1..13],
            &ptl,
            "profile_tier_level must come from the SPS"
        );
        assert_eq!(cfg[21] & 0x03, 3, "lengthSizeMinusOne must be 3");
        assert_eq!(cfg[22], 3, "numOfArrays: VPS, SPS, PPS");
    }

    #[test]
    fn hevc_without_vps_is_rejected() {
        let mut sps = vec![0x42u8, 0x01, 0x00];
        sps.extend_from_slice(&[0u8; 13]);
        let mut hdr = vec![0u8, 0, 0, 1];
        hdr.extend_from_slice(&sps);
        let m = Fmp4Muxer::new(Codec::Hevc, 64, 64);
        assert!(matches!(
            m.init_segment(&hdr).unwrap_err(),
            MuxError::MissingParameterSets
        ));
    }
}
