//! Media Foundation H.264/HEVC encoder (O3: replaces ffmpeg's `h264_nvenc` / `hevc_nvenc` /
//! `h264_mf` / `libx264` paths and the whole C encoder).
//!
//! Vendor encoder MFTs wrap the same silicon NVENC/QuickSync/VCE expose, so hardware encode is
//! preserved, but the `windows` crate ships prebuilt bindings: no C compiler, no bindgen, no
//! libclang. That is the whole reason this is an MFT and not a direct NVENC SDK binding.
//!
//! Hardware encoder MFTs are **asynchronous**: you may only call `ProcessInput` after the
//! transform has told you it wants one, via a `METransformNeedInput` event, and output arrives as
//! `METransformHaveOutput`. That event pump, and the fact that a `NeedInput` seen while draining
//! output must be remembered for the *next* frame rather than dropped, is the bulk of this file.

use std::mem::ManuallyDrop;
use std::sync::Once;
use std::time::{Duration, Instant};

use tracing::{debug, info};
use windows::core::{Interface, Result, GUID, PWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

use super::mux::Codec;

/// How long `encode` will wait for the transform to ask for a frame before giving up. This runs on
/// the video thread, which must never block forever, so the wait is bounded and a timeout is
/// reported as an error that makes the caller rebuild the encoder.
const NEED_INPUT_TIMEOUT: Duration = Duration::from_millis(2000);

/// How long `encode` waits for the frame it just submitted to come back out.
///
/// The C encoder ran one-in-one-out (`delay=0`, `surfaces=1`) so a frame never sat inside the
/// encoder while the next one was captured. Matching that keeps end-to-end latency at one frame.
/// Exceeding this budget is not an error: the output is simply collected on the next call.
/// ponytail: fixed budget; make it adaptive if a slower GPU shows persistent one-frame lag.
const OUTPUT_WAIT: Duration = Duration::from_millis(12);

/// Poll interval while waiting on the transform's event queue. `IMFMediaEventGenerator::GetEvent`
/// has no timeout variant, and its blocking mode would hang the video thread if the driver wedged.
const POLL_INTERVAL: Duration = Duration::from_micros(200);

/// One encoded access unit, in Annex-B form as the MFT emits it.
pub struct Encoded {
    pub data: Vec<u8>,
    pub pts_ms: u64,
    pub keyframe: bool,
}

/// Peak bitrate ceiling in bits/s.
///
/// Ported verbatim from the C encoder's `peak_bitrate_cap` (calibration knob, BUILD-SPEC D5):
/// screen content is compressible but a busy desktop spikes hard, and an uncapped encoder emitted
/// 164-571 Mbps bursts that stalled the link and showed as black/jitter on the client.
pub fn peak_bitrate_cap(width: u32, height: u32, usb_link: bool) -> u32 {
    let pixels = width as f64 * height as f64;
    // Bits per pixel per frame, referenced to 60fps. Raise for quality, lower if the link saturates.
    let bpp = if usb_link { 0.12 } else { 0.07 };
    let bitrate = pixels * 60.0 * bpp;
    let lo = 8_000_000.0;
    let hi = if usb_link {
        150_000_000.0
    } else {
        60_000_000.0
    };
    bitrate.clamp(lo, hi) as u32
}

/// Media Foundation must be started once per process. There is no matching `MFShutdown`: the
/// encoder is created and destroyed per session, and tearing MF down under a surviving one would
/// be worse than letting process exit reclaim it.
fn mf_startup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        // MF needs an initialized apartment on the calling thread. The return is deliberately
        // ignored: S_FALSE (already initialized) and RPC_E_CHANGED_MODE are both fine here.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            tracing::warn!("MFStartup failed: {e}");
        }
    });
}

fn attr_ratio(attrs: &IMFAttributes, key: &GUID, num: u32, den: u32) -> Result<()> {
    unsafe { attrs.SetUINT64(key, ((num as u64) << 32) | den as u64) }
}

fn attr_size(attrs: &IMFAttributes, key: &GUID, w: u32, h: u32) -> Result<()> {
    unsafe { attrs.SetUINT64(key, ((w as u64) << 32) | h as u64) }
}

pub struct MfEncoder {
    transform: IMFTransform,
    /// `Some` for asynchronous (hardware) MFTs, `None` for a synchronous software fallback.
    events: Option<IMFMediaEventGenerator>,
    /// Kept alive for the transform's benefit: it holds the D3D11 device the textures come from.
    _device_manager: IMFDXGIDeviceManager,
    name: String,
    codec: Codec,
    /// `METransformNeedInput` events seen but not yet satisfied. Critical to carry across calls:
    /// one is routinely delivered while draining the previous frame's output, and discarding it
    /// would deadlock the next `encode` against a transform that already asked for its frame.
    pending_need_input: u32,
    /// Whether the transform allocates its own output samples (every hardware encoder does).
    provides_samples: bool,
    output_sample_size: u32,
}

impl MfEncoder {
    /// Open an encoder on `device`. With `allow_hardware` set (the default configuration) vendor
    /// MFTs are tried first and a software MFT is only a last resort; with it clear, hardware
    /// enumeration is skipped entirely.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        codec: Codec,
        bitrate: u32,
        gop: u32,
        fps: u32,
        allow_hardware: bool,
    ) -> Result<Self> {
        mf_startup();

        // The transform needs the *same* D3D11 device the capture textures live on, or it would
        // have to round-trip them through system memory.
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
        let manager = manager.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        unsafe { manager.ResetDevice(device, token)? };

        let subtype = match codec {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
        };

        let mut last_err = windows::core::Error::from(E_FAIL);
        // Hardware first. If every hardware candidate fails to configure, retry allowing software
        // MFTs so a machine without a vendor encoder still streams rather than showing nothing.
        let mut passes = Vec::with_capacity(2);
        if allow_hardware {
            passes.push((
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                "hardware",
            ));
        }
        passes.push((
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            "any",
        ));
        for (flags, kind) in passes {
            for (activate, name) in enumerate_encoders(subtype, flags)? {
                match Self::configure(
                    &activate, &name, &manager, width, height, codec, bitrate, gop, fps,
                ) {
                    Ok(enc) => {
                        info!(
                            "Video encoder opened: {} ({kind}, {:?} {width}x{height} @ {} kbps)",
                            enc.name,
                            codec,
                            bitrate / 1000
                        );
                        return Ok(enc);
                    }
                    Err(e) => {
                        debug!("MFT '{name}' rejected configuration: {e}");
                        last_err = e;
                    }
                }
            }
        }
        Err(last_err)
    }

    #[allow(clippy::too_many_arguments)]
    fn configure(
        activate: &IMFActivate,
        name: &str,
        manager: &IMFDXGIDeviceManager,
        width: u32,
        height: u32,
        codec: Codec,
        bitrate: u32,
        gop: u32,
        fps: u32,
    ) -> Result<Self> {
        let transform: IMFTransform = unsafe { activate.ActivateObject()? };

        let attrs = unsafe { transform.GetAttributes()? };
        // A hardware MFT refuses to do anything until it is unlocked for asynchronous use.
        let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) == 1;
        if is_async {
            unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)? };
        }
        // Tells the encoder to minimise internal buffering rather than optimise throughput.
        let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };

        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?
        };

        // Output type must be set before the input type: the encoder derives what it can accept
        // as input from what it has been asked to produce.
        let out_type = unsafe { MFCreateMediaType()? };
        unsafe {
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(
                &MF_MT_SUBTYPE,
                match codec {
                    Codec::H264 => &MFVideoFormat_H264,
                    Codec::Hevc => &MFVideoFormat_HEVC,
                },
            )?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_type.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                match codec {
                    // Main profile: Baseline lacks CABAC, High is not universally decodable on
                    // the Android clients this streams to.
                    Codec::H264 => eAVEncH264VProfile_Main.0 as u32,
                    Codec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
                },
            )?;
        }
        let out_attrs: IMFAttributes = out_type.cast()?;
        attr_size(&out_attrs, &MF_MT_FRAME_SIZE, width, height)?;
        attr_ratio(&out_attrs, &MF_MT_FRAME_RATE, fps, 1)?;
        attr_ratio(&out_attrs, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        unsafe { transform.SetOutputType(0, &out_type, 0)? };

        // Input: NV12 from the video processor, tagged studio-range to match what `csc.rs` writes.
        let in_type = unsafe { MFCreateMediaType()? };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            let _ = in_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        }
        let in_attrs: IMFAttributes = in_type.cast()?;
        attr_size(&in_attrs, &MF_MT_FRAME_SIZE, width, height)?;
        attr_ratio(&in_attrs, &MF_MT_FRAME_RATE, fps, 1)?;
        attr_ratio(&in_attrs, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        unsafe { transform.SetInputType(0, &in_type, 0)? };

        // Rate control and latency knobs. Individually optional: encoders vary in what they
        // expose, and rejecting an encoder because it lacks one property would be worse than
        // running it with a driver default.
        if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
            let set = |key: &GUID, v: VARIANT| unsafe {
                if let Err(e) = codec_api.SetValue(key, &v) {
                    debug!("codec property {key:?} not settable: {e}");
                }
            };
            set(
                &CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            );
            set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
            set(&CODECAPI_AVEncCommonLowLatency, VARIANT::from(true));
            set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(gop));
            // No B-frames and a single reference frame: both add reordering delay, and the C
            // encoder disabled them for the same reason (`max_b_frames = 0`).
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            set(&CODECAPI_AVEncVideoMaxNumRefFrame, VARIANT::from(1u32));
            // 0 = favour speed over quality, which is what a live screen share wants.
            set(&CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(0u32));
        }

        let stream_info = unsafe { transform.GetOutputStreamInfo(0)? };
        let provides_samples = stream_info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32
            != 0;

        let events = if is_async {
            Some(transform.cast::<IMFMediaEventGenerator>()?)
        } else {
            None
        };

        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }

        Ok(Self {
            transform,
            events,
            _device_manager: manager.clone(),
            name: name.to_string(),
            codec,
            pending_need_input: 0,
            provides_samples,
            output_sample_size: stream_info.cbSize.max(1 << 20),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// The encoder's Annex-B parameter sets, if it publishes them up front. Some MFTs only fill
    /// this in after the first frame, so callers must be able to fall back to scraping the first
    /// encoded keyframe instead.
    pub fn sequence_header(&self) -> Option<Vec<u8>> {
        unsafe {
            let mt = self.transform.GetOutputCurrentType(0).ok()?;
            let size = mt.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u8; size as usize];
            mt.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
                .ok()?;
            Some(buf)
        }
    }

    /// Submit one NV12 texture and collect whatever the encoder hands back.
    ///
    /// The returned frames are not necessarily for `pts_ms`: an encoder is a pipeline, so a call
    /// may return the previous frame, this frame, or nothing at all. Each `Encoded` carries its
    /// own timestamp, so the caller must use that rather than assuming.
    pub fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        subresource: u32,
        pts_ms: u64,
        duration_ms: u64,
    ) -> Result<Vec<Encoded>> {
        let sample = unsafe {
            let buffer =
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, subresource, false)?;
            // Some MFTs reject a buffer whose current length is still zero.
            if let Ok(two_d) = buffer.cast::<IMF2DBuffer>() {
                if let Ok(len) = two_d.GetContiguousLength() {
                    let _ = buffer.SetCurrentLength(len);
                }
            }
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // MF timestamps are in 100ns units; our pts are milliseconds.
            sample.SetSampleTime(pts_ms as i64 * 10_000)?;
            sample.SetSampleDuration(duration_ms.max(1) as i64 * 10_000)?;
            sample
        };

        let mut out = Vec::new();
        if self.events.is_none() {
            unsafe { self.transform.ProcessInput(0, &sample, 0)? };
            while self.process_output(&mut out)? {}
            return Ok(out);
        }

        // Wait (bounded) until the transform has asked for a frame, servicing any output it
        // produces meanwhile. `pending_need_input` is usually already non-zero in steady state,
        // so this loop normally does not run at all.
        let deadline = Instant::now() + NEED_INPUT_TIMEOUT;
        while self.pending_need_input == 0 {
            if !self.poll_event(&mut out)? {
                if Instant::now() >= deadline {
                    return Err(windows::core::Error::new(
                        E_FAIL,
                        "encoder never requested input",
                    ));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
        self.pending_need_input -= 1;
        unsafe { self.transform.ProcessInput(0, &sample, 0)? };

        // Give this frame a bounded window to come back out, so we stay one-in-one-out rather
        // than always trailing a frame behind.
        let produced = out.len();
        let deadline = Instant::now() + OUTPUT_WAIT;
        while out.len() == produced && Instant::now() < deadline {
            if !self.poll_event(&mut out)? {
                std::thread::sleep(POLL_INTERVAL);
            }
        }
        // Sweep anything else already queued, without waiting.
        while self.poll_event(&mut out)? {}
        Ok(out)
    }

    /// Handle one queued transform event. Returns `false` if the queue was empty.
    fn poll_event(&mut self, out: &mut Vec<Encoded>) -> Result<bool> {
        let events = match self.events.as_ref() {
            Some(e) => e.clone(),
            None => return Ok(false),
        };
        // NO_WAIT returns MF_E_NO_EVENTS_AVAILABLE rather than blocking when the queue is empty.
        let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(e) => e,
            Err(_) => return Ok(false),
        };
        let kind = unsafe { event.GetType()? };
        if kind == METransformNeedInput.0 as u32 {
            self.pending_need_input += 1;
        } else if kind == METransformHaveOutput.0 as u32 {
            self.process_output(out)?;
        }
        Ok(true)
    }

    /// Pull one output sample. Returns `false` when the transform has nothing ready.
    fn process_output(&mut self, out: &mut Vec<Encoded>) -> Result<bool> {
        let preallocated = if self.provides_samples {
            None
        } else {
            unsafe {
                let sample = MFCreateSample()?;
                let buffer = MFCreateMemoryBuffer(self.output_sample_size)?;
                sample.AddBuffer(&buffer)?;
                Some(sample)
            }
        };

        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(preallocated),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };

        // `pSample`/`pEvents` are ManuallyDrop, so nothing releases them unless we take them back
        // out. Do it on every path, including the error one, or we leak a sample per call.
        let sample = ManuallyDrop::into_inner(std::mem::replace(
            &mut buffers[0].pSample,
            ManuallyDrop::new(None),
        ));
        drop(ManuallyDrop::into_inner(std::mem::replace(
            &mut buffers[0].pEvents,
            ManuallyDrop::new(None),
        )));

        if let Err(e) = result {
            // "Need more input" is the normal way to learn the pipeline is drained.
            if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(false);
            }
            return Err(e);
        }

        let sample = match sample {
            Some(s) => s,
            None => return Ok(false),
        };
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
            buffer.Unlock()?;

            out.push(Encoded {
                data,
                pts_ms: (sample.GetSampleTime().unwrap_or(0) / 10_000).max(0) as u64,
                keyframe: sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0,
            });
        }
        Ok(true)
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

/// Every registered encoder MFT that claims to produce `subtype` from NV12, best match first.
fn enumerate_encoders(subtype: GUID, flags: MFT_ENUM_FLAG) -> Result<Vec<(IMFActivate, String)>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };

    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&input),
            Some(&output),
            &mut activates,
            &mut count,
        )?
    };

    let mut found = Vec::new();
    unsafe {
        for i in 0..count as usize {
            // `read` moves the interface out of the array so it is released normally; cloning
            // instead would leave the original reference stranded when we free the array.
            if let Some(activate) = std::ptr::read(activates.add(i)) {
                let name = friendly_name(&activate);
                found.push((activate, name));
            }
        }
        CoTaskMemFree(Some(activates as *const std::ffi::c_void));
    }
    Ok(found)
}

fn friendly_name(activate: &IMFActivate) -> String {
    const UNKNOWN: &str = "unknown MFT";
    unsafe {
        let mut value = PWSTR::null();
        let mut len = 0u32;
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut value, &mut len)
            .is_err()
            || value.is_null()
        {
            return UNKNOWN.to_string();
        }
        let name = value.to_string().unwrap_or_else(|_| UNKNOWN.to_string());
        // The string is caller-owned; MF allocated it with CoTaskMemAlloc.
        CoTaskMemFree(Some(value.0 as *const std::ffi::c_void));
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_cap_matches_the_c_encoder() {
        // Linear region: pixels * 60 * bpp, with the USB link getting the fatter 0.12 bpp.
        assert_eq!(peak_bitrate_cap(1920, 1080, true), 14_929_920);
        assert_eq!(peak_bitrate_cap(1920, 1080, false), 8_709_120);
        assert_eq!(peak_bitrate_cap(3840, 2160, true), 59_719_680);

        // Ceilings: 8K would ask for 239 Mbps on USB and 139 Mbps on Wi-Fi. Both must clamp, or
        // a busy desktop bursts hard enough to stall the link (the black-screen failure mode).
        assert_eq!(peak_bitrate_cap(7680, 4320, true), 150_000_000);
        assert_eq!(peak_bitrate_cap(7680, 4320, false), 60_000_000);

        // Floor: tiny frames must hold 8 Mbps rather than collapse to a few hundred kbps.
        assert_eq!(peak_bitrate_cap(320, 240, true), 8_000_000);
    }
}
