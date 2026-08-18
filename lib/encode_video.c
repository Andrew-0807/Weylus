#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavformat/avio.h>
#include <libavutil/buffer.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/mem.h>
#include <libavutil/cpu.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libavutil/pixfmt.h>
#include <libswscale/swscale.h>

#ifdef _WIN32
#include <windows.h>
#endif

#include "error.h"
#include "log.h"

#ifdef HAS_VAAPI
#include <libavutil/hwcontext_vaapi.h>
#include <va/va.h>
#endif

#if defined(_WIN32) && defined(HAS_NVENC)
#define COBJMACROS // enable the ID3D11*_Method(this, ...) C vtable helpers from d3d11.h
#include <libavutil/hwcontext_d3d11va.h>
#endif

const AVRational TIME_BASE = {1, 1000};

typedef struct ScaleContext
{
	AVFilterGraph* filter_graph_scale;
	AVFilterContext* buffersink_scale_ctx;
	AVFilterContext* buffersrc_scale_ctx;
	AVFrame* frame_in;
	AVFrame* frame_out;
} ScaleContext;

typedef struct Scalers
{
	ScaleContext bgr0;
	ScaleContext rgb0;
	ScaleContext rgb;
	AVBufferRef* hw_frames_ctx;
	AVFrame* frame_out;
} Scalers;

// Parallel color conversion for the no-scale fast path. The scale filtergraph runs swscale
// single-threaded, which caps BGR0->NV12 near ~50fps at 4K. When no scaling is needed (the
// capture is already at the target resolution — the common real case), a horizontal band is an
// independent sub-image for pure CSC (output row == input row; NV12/420P chroma stays within the
// band on even boundaries), so we convert N bands concurrently, one SwsContext + thread per band.
// Windows-only threading; other platforms and the scaling path fall back to the filtergraph.
#define PCSC_MAX_SLICES 16
typedef struct ParallelCsc
{
	int active;
	int n;                            // slice/thread count
	int width;
	int height;
	enum AVPixelFormat src_fmt;       // fmt the sws contexts were built for (AV_PIX_FMT_NONE = none)
	enum AVPixelFormat dst_fmt;       // NV12 or YUV420P
	int band_y[PCSC_MAX_SLICES + 1];  // even row boundaries; band_y[n] == height
	struct SwsContext* sws[PCSC_MAX_SLICES];
	AVFrame* frame;                   // reusable output frame the encoder reads
} ParallelCsc;

void pcsc_free(ParallelCsc* p);
#ifdef _WIN32
static void pcsc_init(ParallelCsc* p, int width, int height, enum AVPixelFormat dst_fmt);
static int pcsc_convert(
	ParallelCsc* p, const uint8_t* src, int src_stride, enum AVPixelFormat src_fmt);
#endif

typedef struct VideoContext
{
	AVFormatContext* oc;
	AVCodecContext* c;

	// pointer to the frame to be encoded, one of frame_out in scalers.bgr0/rgb0/rgb
	AVFrame* frame;

	Scalers scalers;

	AVBufferRef* hw_device_ctx;

	AVPacket* pkt;
	AVStream* st;
	int width_out;
	int height_out;
	int width_in;
	int height_in;
	void* buf;
	void* rust_ctx;
	int pts;
	int initialized;
	int frame_allocated;
	int try_vaapi;
	int try_nvenc;
	int try_videotoolbox;
	int try_mediafoundation;
	// Calibration knob (BUILD-SPEC D5): 1 => tune for the fat, reliable USB link
	// (steady high-bitrate, low-latency); 0 => historical lossy-Wi-Fi tuning.
	int usb_link;
	// 1 => encode HEVC (H.265) on the NVENC path (RTX-class GPU + native MediaCodec client);
	// 0 => H.264. Set per-session by the negotiated client codec. Only the NVENC path honors
	// this today; the software/MediaFoundation fallbacks stay H.264.
	int hevc;
	// Name of the encoder actually opened (e.g. "h264_nvenc", "hevc_nvenc", "libx264"); NULL
	// until open_video succeeds. Lets Rust confirm HW encode engaged / drives codec negotiation.
	const char* codec_name;
	// Multi-threaded no-scale color conversion; inactive unless enabled in open_video.
	ParallelCsc pcsc;
	// Zero-copy GPU path (docs/gpu-zero-copy-plan.md): when a capturer shares its D3D11 device
	// and no scaling is needed, capture hands us a GPU texture and we CopySubresourceRegion it
	// into an nvenc D3D11 pool frame — no CPU colour conversion, no system-memory copy. All NULL
	// => the CPU NV12 path is used instead. Stored as void* so this struct compiles everywhere.
	void* d3d11_device;            // ID3D11Device* shared with the capturer (borrowed)
	void* d3d11_imm;               // ID3D11DeviceContext* immediate context (AddRef'd)
	AVBufferRef* d3d11_frames_ctx; // nvenc's D3D11 BGRA frame pool
	AVFrame* d3d11_frame;          // reusable pool frame we copy into and encode
} VideoContext;

// this is a rust function and lives in src/video.rs
int write_video_packet(void* rust_ctx, const uint8_t* buf, int buf_size);

#if defined(__clang__) || defined(__GNUC__)
void log_callback(__attribute__((unused)) void* _ptr, int level, const char* fmt_orig, va_list args)
#else
void log_callback(void* _ptr, int level, const char* fmt_orig, va_list args)
#endif
{
	char fmt[256] = {0};
	strncpy(fmt, fmt_orig, sizeof(fmt) - 1);
	int done = 0;
	// strip whitespaces from end
	for (int i = sizeof(fmt) - 1; i >= 0 && !done; --i)
		switch (fmt[i])
		{
		case ' ':
		case '\n':
		case '\t':
		case '\r':
			fmt[i] = '\0';
			break;
		case '\0':
			break;
		default:
			done = 1;
		}
	char buf[2048];
	vsnprintf(buf, sizeof(buf), fmt, args);
	switch (level)
	{
	case AV_LOG_FATAL:
	case AV_LOG_ERROR:
	case AV_LOG_PANIC:
		log_error("%s", buf);
		break;
	case AV_LOG_INFO:
		log_info("%s", buf);
		break;
	case AV_LOG_WARNING:
		log_warn("%s", buf);
		break;
	case AV_LOG_QUIET:
		break;
	case AV_LOG_VERBOSE:
		log_debug("%s", buf);
		break;
	case AV_LOG_DEBUG:
		log_trace("%s", buf);
		break;
	}
}

// called in src/log.rs
void init_ffmpeg_logger() { av_log_set_callback(log_callback); }

void set_codec_params(VideoContext* ctx)
{
	/* resolution must be a multiple of two */
	ctx->c->width = ctx->width_out;
	ctx->c->height = ctx->height_out;
	ctx->c->time_base = TIME_BASE;
	// Frame timing is VFR: pts are real wall-clock milliseconds via time_base (1/1000). But
	// leaving framerate unset makes ffmpeg's encoders derive fps from time_base = 1000 fps, which
	// inflates the computed H.264 level absurdly: at 1440p it forced level 6.2 (which Android
	// decoders reject -> black/gray), and at 4K no valid level exists at all -> NVENC "Invalid
	// Level" + MediaFoundation "MB rate > level limit" -> silent fallback to software libx264 that
	// can't sustain 4K (VBV underflows -> the client decoder starves and greys out). Give the level/
	// RC heuristics a sane 60fps hint so they pick a real, Android-decodable level; this is only a
	// hint for level/bitrate math and does not change the ms-accurate VFR pts.
	ctx->c->framerate = (AVRational){60, 1};

	// Keyframe interval. A long GOP saves bitrate but is a trap for a *live* client: any lost or
	// dropped frame (the encoder drops whole frames under backpressure) leaves the decoder with no
	// valid reference until the next IDR, which shows as a gray screen that only slowly repaints
	// from stray intra macroblocks. Keep the GOP ~1s so recovery is fast; the USB link gets a
	// slightly longer GOP than lossy Wi-Fi but nowhere near the old 120-frame (~2s) stall window.
	ctx->c->gop_size = ctx->usb_link ? 60 : 30;
	// no B-frames to reduce latency
	ctx->c->max_b_frames = 0;
	if (ctx->oc->oformat->flags & AVFMT_GLOBALHEADER)
		ctx->c->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
}

void destroy_scale_ctx(ScaleContext* ctx)
{
	avfilter_graph_free(&ctx->filter_graph_scale);
	if (ctx->frame_in)
		av_frame_free(&ctx->frame_in);
}

void init_scaler(
	ScaleContext* ctx,
	int width_in,
	int height_in,
	int width_out,
	int height_out,
	enum AVPixelFormat pix_fmt_in,
	enum AVPixelFormat pix_fmt_out,
	AVBufferRef* hw_device_ctx,
	enum AVPixelFormat pix_fmt_sw_out,
	AVFrame* frame_out,
	Error* err)
{
	int ret = 0;

	ctx->frame_in = av_frame_alloc();
	if (!ctx->frame_in)
		ERROR(err, 1, "Failed to allocate frame_in for scale filter!");

	ctx->frame_out = frame_out;

	ctx->frame_in->format = pix_fmt_in;
	ctx->frame_in->width = width_in;
	ctx->frame_in->height = height_in;
	ret = av_frame_get_buffer(ctx->frame_in, 0);
	if (ret)
	{
		destroy_scale_ctx(ctx);
		ERROR(
			err,
			1,
			"Failed to allocate buffer for frame_in for scale filter: %s!",
			av_err2str(ret));
	}

	char args[512];
	const AVFilter* buffersrc = avfilter_get_by_name("buffer");
	const AVFilter* buffersink = avfilter_get_by_name("buffersink");
	AVFilterInOut* outputs = avfilter_inout_alloc();
	AVFilterInOut* inputs = avfilter_inout_alloc();

	ctx->filter_graph_scale = avfilter_graph_alloc();
	if (!outputs || !inputs || !ctx->filter_graph_scale)
	{
		ret = AVERROR(ENOMEM);
		goto end;
	}

	avfilter_graph_set_auto_convert(ctx->filter_graph_scale, AVFILTER_AUTO_CONVERT_NONE);

	/* buffer video source: the decoded frames from the decoder will be inserted here. */
	snprintf(
		args,
		sizeof(args),
		"video_size=%dx%d:pix_fmt=%d:time_base=%d/%d:pixel_aspect=%d/%d",
		width_in,
		height_in,
		pix_fmt_in,
		TIME_BASE.num,
		TIME_BASE.den,
		1,
		1);

	ret = avfilter_graph_create_filter(
		&ctx->buffersrc_scale_ctx, buffersrc, "in", args, NULL, ctx->filter_graph_scale);
	if (ret < 0)
	{
		log_warn("Cannot create buffer source");
		goto end;
	}

	/* buffer video sink: to terminate the filter chain. */
	ctx->buffersink_scale_ctx =
		avfilter_graph_alloc_filter(ctx->filter_graph_scale, buffersink, "out");

	if (ctx->buffersink_scale_ctx == NULL)
	{
		log_warn("Cannot allocate buffer sink");
		goto end;
	}

	ret = av_opt_set_array(
		ctx->buffersink_scale_ctx,
		"pixel_formats",
		AV_OPT_SEARCH_CHILDREN,
		0,
		1,
		AV_OPT_TYPE_PIXEL_FMT,
		&pix_fmt_out);
	if (ret < 0)
	{
		log_warn("Cannot set output pixel format: %s", av_err2str(ret));
		goto end;
	}

	ret = avfilter_init_dict(ctx->buffersink_scale_ctx, NULL);
	if (ret < 0)
	{
		log_warn("Cannot init buffer sink");
		goto end;
	}

	outputs->name = av_strdup("in");
	outputs->filter_ctx = ctx->buffersrc_scale_ctx;
	outputs->pad_idx = 0;
	outputs->next = NULL;

	inputs->name = av_strdup("out");
	inputs->filter_ctx = ctx->buffersink_scale_ctx;
	inputs->pad_idx = 0;
	inputs->next = NULL;

	switch (pix_fmt_out)
	{
	case AV_PIX_FMT_CUDA:
		if (pix_fmt_in == AV_PIX_FMT_RGB24)
		{
			snprintf(
				args,
				sizeof(args),
				"scale=w=%d:h=%d:flags=fast_bilinear,hwupload_cuda",
				width_out,
				height_out);
		}
		else
		{
			snprintf(
				args,
				sizeof(args),
#ifdef HAS_LIBNPP
				"scale,format=nv12,hwupload_cuda,scale_npp=w=%d:h=%d:format=%s:interp_algo=nn",
#else
				"hwupload_cuda,scale_cuda=w=%d:h=%d:format=%s:interp_algo=nearest",
#endif
				width_out,
				height_out,
				av_get_pix_fmt_name(pix_fmt_sw_out));
		}
		break;
	case AV_PIX_FMT_VAAPI:
		if (pix_fmt_in == AV_PIX_FMT_RGB24)
			snprintf(
				args,
				sizeof(args),
				"scale=w=%d:h=%d:flags=fast_bilinear,hwupload",
				width_out,
				height_out);
		else
			snprintf(
				args,
				sizeof(args),
				"hwupload,scale_vaapi=w=%d:h=%d:format=%s:mode=fast",
				width_out,
				height_out,
				av_get_pix_fmt_name(pix_fmt_sw_out));
		break;
	default:
		snprintf(args, sizeof(args), "scale=w=%d:h=%d:flags=fast_bilinear", width_out, height_out);
	}

	if ((ret = avfilter_graph_parse_ptr(ctx->filter_graph_scale, args, &inputs, &outputs, NULL)) <
		0)
	{
		log_warn("Failed to parse filter");
		goto end;
	}

	for (unsigned int i = 0; i < ctx->filter_graph_scale->nb_filters; i++)
	{
		AVFilterContext* filt = ctx->filter_graph_scale->filters[i];
		if (strcmp(filt->filter->name, "hwupload") == 0)
		{
			filt->hw_device_ctx = av_buffer_ref(hw_device_ctx);
		}
	}

	if ((ret = avfilter_graph_config(ctx->filter_graph_scale, NULL)) < 0)
	{
		log_warn("Failed to configure filter graph");
		goto end;
	}

end:
	avfilter_inout_free(&inputs);
	avfilter_inout_free(&outputs);

	if (ret != 0)
	{
		destroy_scale_ctx(ctx);
		ERROR(
			err,
			1,
			"Setting up scale filter %s -> %s (sw: %s) failed!",
			av_get_pix_fmt_name(pix_fmt_in),
			av_get_pix_fmt_name(pix_fmt_out),
			av_get_pix_fmt_name(pix_fmt_sw_out));
	}
	else
	{
		log_debug(
			"Scale filter set %s -> %s (sw: %s) up!",
			av_get_pix_fmt_name(pix_fmt_in),
			av_get_pix_fmt_name(pix_fmt_out),
			av_get_pix_fmt_name(pix_fmt_sw_out));
	}
}

void destroy_scalers(Scalers* s)
{
	destroy_scale_ctx(&s->bgr0);
	destroy_scale_ctx(&s->rgb0);
	destroy_scale_ctx(&s->rgb);
	if (s->frame_out)
		av_frame_free(&s->frame_out);
}

void init_scalers(
	Scalers* ctx,
	int width_in,
	int height_in,
	int width_out,
	int height_out,
	enum AVPixelFormat pix_fmt_out,
	enum AVPixelFormat pix_fmt_sw_out,
	AVBufferRef* hw_device_ctx,
	Error* err)
{
	int ret;
	ctx->frame_out = av_frame_alloc();
	if (!ctx->frame_out)
	{
		destroy_scalers(ctx);
		ERROR(err, 1, "Failed to allocate frame_out for scale filter!");
	}

	if (hw_device_ctx != NULL)
	{

		AVBufferRef* hw_frames_ref;
		AVHWFramesContext* frames_ctx = NULL;
		if (!(hw_frames_ref = av_hwframe_ctx_alloc(hw_device_ctx)))
		{
			destroy_scalers(ctx);
			ERROR(err, 1, "Failed to create HW frame context.");
		}
		frames_ctx = (AVHWFramesContext*)(hw_frames_ref->data);
		frames_ctx->format = pix_fmt_out;
		frames_ctx->sw_format = pix_fmt_sw_out;
		frames_ctx->width = width_out;
		frames_ctx->height = height_out;
		frames_ctx->initial_pool_size = 20;
		if ((ret = av_hwframe_ctx_init(hw_frames_ref)) < 0)
		{
			av_buffer_unref(&hw_frames_ref);
			destroy_scalers(ctx);
			ERROR(
				err,
				1,
				"Failed to initialize HW frame context."
				"Error code: %s",
				av_err2str(ret));
		}

		ctx->hw_frames_ctx = av_buffer_ref(hw_frames_ref);
		ret = av_hwframe_get_buffer(ctx->hw_frames_ctx, ctx->frame_out, 0);
		if (ret < 0)
		{
			av_buffer_unref(&hw_frames_ref);
			destroy_scalers(ctx);
			ERROR(
				err,
				1,
				"Could not allocate video hardware frame data for scaling: %s",
				av_err2str(ret));
		}
		av_buffer_unref(&hw_frames_ref);
	}

	enum AVPixelFormat pix_fmts[] = {AV_PIX_FMT_BGR0, AV_PIX_FMT_RGB0, AV_PIX_FMT_RGB24};
	ScaleContext* scalers[] = {&ctx->bgr0, &ctx->rgb0, &ctx->rgb};
	for (int i = 0; i < 3; i++)
	{
		init_scaler(
			scalers[i],
			width_in,
			height_in,
			width_out,
			height_out,
			pix_fmts[i],
			pix_fmt_out,
			hw_device_ctx,
			pix_fmt_sw_out,
			ctx->frame_out,
			err);
		OK_OR_ABORT(err);
	}
}

void scale_frame(ScaleContext* ctx, Error* err)
{
	int ret;
	if ((ret = av_buffersrc_add_frame_flags(
				   ctx->buffersrc_scale_ctx, ctx->frame_in, AV_BUFFERSRC_FLAG_KEEP_REF)) < 0)
	{
		ERROR(err, ret, "Error adding frame to buffer source: %s.", av_err2str(ret));
	}

	av_frame_unref(ctx->frame_out);

	while (1)
	{
		int ret = av_buffersink_get_frame(ctx->buffersink_scale_ctx, ctx->frame_out);
		if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
			break;
		if (ret < 0)
		{
			ERROR(err, ret, "Error reading frame from buffer sink: %s.", av_err2str(ret));
		}
	}
}

// Peak-bitrate ceiling (bits/s) for the encoders. Screen content is highly compressible,
// but a busy desktop (video, scrolling) can spike hard; without a cap the software path
// emitted 164-571 Mbps bursts that stalled the transport and showed as black/jitter on the
// client. Scale the cap with output resolution and the link type (the USB link is fat, so it
// gets more headroom for higher sustained quality). Calibration knob: raise `bpp` for more
// quality, lower it if the link ever saturates.
static int64_t peak_bitrate_cap(VideoContext* ctx)
{
	int64_t pixels = (int64_t)ctx->width_out * ctx->height_out;
	// bits per pixel per frame, referenced to 60fps (real RC adapts to the actual rate).
	double bpp = ctx->usb_link ? 0.12 : 0.07;
	int64_t bitrate = (int64_t)((double)pixels * 60.0 * bpp);
	int64_t lo = 8000000;                                    // 8 Mbps floor
	int64_t hi = ctx->usb_link ? 150000000 : 60000000;       // link-dependent ceiling
	if (bitrate < lo)
		bitrate = lo;
	if (bitrate > hi)
		bitrate = hi;
	return bitrate;
}

#if defined(_WIN32) && defined(HAS_NVENC)
// Zero-copy path (design B, docs/gpu-zero-copy-plan.md): wrap the capturer's ID3D11Device in an
// ffmpeg d3d11va hwdevice, let nvenc own a BGRA D3D11 frame pool, and open nvenc with D3D11
// input. Per frame we CopySubresourceRegion the DXGI texture into a pool frame (fill_d3d11), so
// no CPU colour conversion and no system-memory traffic. Returns 1 on success; on any failure it
// cleans up and returns 0 so open_video falls through to the system-memory NV12 path.
static int setup_d3d11_nvenc(VideoContext* ctx)
{
	AVBufferRef* devref = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
	if (!devref)
		return 0;
	AVHWDeviceContext* dc = (AVHWDeviceContext*)devref->data;
	AVD3D11VADeviceContext* d3dctx = (AVD3D11VADeviceContext*)dc->hwctx;
	// Borrow the capturer's device; AddRef so ffmpeg's unref doesn't destroy it under the capturer.
	d3dctx->device = (ID3D11Device*)ctx->d3d11_device;
	ID3D11Device_AddRef(d3dctx->device);
	if (av_hwdevice_ctx_init(devref) < 0)
	{
		av_buffer_unref(&devref);
		return 0;
	}

	AVBufferRef* frames = av_hwframe_ctx_alloc(devref);
	if (!frames)
	{
		av_buffer_unref(&devref);
		return 0;
	}
	AVHWFramesContext* fc = (AVHWFramesContext*)frames->data;
	fc->format = AV_PIX_FMT_D3D11;
	fc->sw_format = AV_PIX_FMT_BGRA; // spike-confirmed: nvenc does BGRA->NV12 in HW
	fc->width = ctx->width_out;
	fc->height = ctx->height_out;
	fc->initial_pool_size = 4;
	AVD3D11VAFramesContext* d3dfc = (AVD3D11VAFramesContext*)fc->hwctx;
	d3dfc->BindFlags = D3D11_BIND_RENDER_TARGET; // nvenc input surfaces must be RT-capable
	if (av_hwframe_ctx_init(frames) < 0)
	{
		av_buffer_unref(&frames);
		av_buffer_unref(&devref);
		return 0;
	}

	const AVCodec* codec = avcodec_find_encoder_by_name(ctx->hevc ? "hevc_nvenc" : "h264_nvenc");
	if (!codec)
	{
		av_buffer_unref(&frames);
		av_buffer_unref(&devref);
		return 0;
	}
	ctx->c = avcodec_alloc_context3(codec);
	if (!ctx->c)
	{
		av_buffer_unref(&frames);
		av_buffer_unref(&devref);
		return 0;
	}
	ctx->c->pix_fmt = AV_PIX_FMT_D3D11;
	ctx->c->hw_frames_ctx = av_buffer_ref(frames);
	// Same low-latency CBR tuning as the system-memory NVENC path.
	av_opt_set(ctx->c->priv_data, "preset", "p1", 0);
	av_opt_set(ctx->c->priv_data, "zerolatency", "1", 0);
	av_opt_set(ctx->c->priv_data, "tune", "ull", 0);
	av_opt_set(ctx->c->priv_data, "rc", "cbr", 0);
	av_opt_set(ctx->c->priv_data, "delay", "0", 0);
	av_opt_set(ctx->c->priv_data, "forced-idr", "1", 0);
	if (ctx->hevc)
		av_opt_set(ctx->c->priv_data, "profile", "main", 0);
	int64_t cap = peak_bitrate_cap(ctx);
	ctx->c->bit_rate = cap;
	ctx->c->rc_max_rate = cap;
	ctx->c->rc_min_rate = cap;
	ctx->c->rc_buffer_size = (int)(cap / 4);
	set_codec_params(ctx);

	if (avcodec_open2(ctx->c, codec, NULL) < 0)
	{
		avcodec_free_context(&ctx->c);
		av_buffer_unref(&frames);
		av_buffer_unref(&devref);
		return 0;
	}

	ctx->hw_device_ctx = devref;   // freed in destroy_video_encoder
	ctx->d3d11_frames_ctx = frames; // freed in destroy_video_encoder
	ctx->d3d11_imm = (void*)d3dctx->device_context;
	ID3D11DeviceContext_AddRef((ID3D11DeviceContext*)ctx->d3d11_imm);
	log_info("Video: zero-copy D3D11 path engaged (%s, BGRA texture -> nvenc)", codec->name);
	return 1;
}
#endif

void open_video(VideoContext* ctx, Error* err)
{
	if (ctx->width_out <= 1 || ctx->height_out <= 1)
		ERROR(
			err,
			1,
			"Invalid size for video: width = %d, height = %d",
			ctx->width_out,
			ctx->height_out);

	const AVCodec* codec;
	int ret;

	avformat_alloc_output_context2(&ctx->oc, NULL, "mp4", NULL);
	if (!ctx->oc)
	{
		ERROR(err, 1, "Could not find output format mp4.");
	}

	int using_hw = 0;

#ifdef HAS_VAAPI
	char* vaapi_device = getenv("WEYLUS_VAAPI_DEVICE");

	if (ctx->try_vaapi &&
		av_hwdevice_ctx_create(
			&ctx->hw_device_ctx, AV_HWDEVICE_TYPE_VAAPI, vaapi_device, NULL, 0) == 0)
	{

		if (ctx->hw_device_ctx)
		{
			AVHWFramesConstraints* cst =
				av_hwdevice_get_hwframe_constraints(ctx->hw_device_ctx, NULL);
			if (cst)
			{
				for (enum AVPixelFormat* fmt = cst->valid_sw_formats; *fmt != AV_PIX_FMT_NONE;
					 ++fmt)
				{
					log_debug("VAAPI: valid pix_fmt: %s", av_get_pix_fmt_name(*fmt));
				}
				av_hwframe_constraints_free(&cst);
			}
		}

		codec = avcodec_find_encoder_by_name("h264_vaapi");
		if (codec)
		{
			ctx->c = avcodec_alloc_context3(codec);
			if (ctx->c)
			{
				Error err = {0};
				init_scalers(
					&ctx->scalers,
					ctx->width_in,
					ctx->height_in,
					ctx->width_out,
					ctx->height_out,
					AV_PIX_FMT_VAAPI,
					AV_PIX_FMT_NV12,
					ctx->hw_device_ctx,
					&err);
				if (err.code)
				{
					log_warn("Failed to initialize scaler: %s", err.error_str);
					avcodec_free_context(&ctx->c);
				}
				else
				{
					ctx->c->pix_fmt = AV_PIX_FMT_VAAPI;
					ctx->c->hw_frames_ctx = ctx->scalers.hw_frames_ctx;
					av_opt_set(ctx->c->priv_data, "quality", "7", 0);
					av_opt_set(ctx->c->priv_data, "qp", "23", 0);
					set_codec_params(ctx);

					if ((ret = avcodec_open2(ctx->c, codec, NULL) == 0))
						using_hw = 1;
					else
					{
						log_debug("Could not open codec: %s!", av_err2str(ret));
						avcodec_free_context(&ctx->c);
						av_buffer_unref(&ctx->hw_device_ctx);
						destroy_scalers(&ctx->scalers);
					}
				}
			}
		}
		else
			av_buffer_unref(&ctx->hw_device_ctx);
	}
#endif

#if defined(_WIN32) && defined(HAS_NVENC)
	// Zero-copy D3D11 first: only when the capturer shares a device and no scaling is needed
	// (nvenc can't scale). Falls through to the system-memory NV12 path on any failure.
	if (ctx->try_nvenc && !using_hw && ctx->d3d11_device && ctx->width_out == ctx->width_in &&
		ctx->height_out == ctx->height_in)
	{
		if (setup_d3d11_nvenc(ctx))
			using_hw = 1;
	}
#endif

#ifdef HAS_NVENC
	// NVENC hardware encode. We feed NV12 frames from system memory and let nvenc upload them,
	// instead of building a CUDA frames context + `hwupload_cuda,scale_cuda` filter graph. That
	// CUDA filter chain is not reliably present in this ffmpeg build, so `avcodec_open2` was
	// failing silently and the whole encoder fell back to software libx264 (the root cause of the
	// uncapped-bitrate/black-screen instability). The CPU BGR->NV12 scale is multi-threaded (see
	// init_scaler / nb_threads) so it isn't the throughput wall it used to be. NB: feeding BGR0
	// straight to nvenc (GPU-side CSC) was measured SLOWER — 2.67x the upload bytes caps it near
	// 75fps regardless of resolution, worse than threaded NV12 at 1440p. So we keep NV12.
	if (ctx->try_nvenc && !using_hw)
	{
		const char* nvenc_name = ctx->hevc ? "hevc_nvenc" : "h264_nvenc";
		codec = avcodec_find_encoder_by_name(nvenc_name);
		if (codec)
		{
			ctx->c = avcodec_alloc_context3(codec);
			if (ctx->c)
			{
				Error err_nv = {0};
				init_scalers(
					&ctx->scalers,
					ctx->width_in,
					ctx->height_in,
					ctx->width_out,
					ctx->height_out,
					AV_PIX_FMT_NV12,
					AV_PIX_FMT_NV12,
					NULL,
					&err_nv);
				if (err_nv.code)
				{
					log_warn("Failed to initialize NVENC scaler: %s", err_nv.error_str);
					avcodec_free_context(&ctx->c);
				}
				else
				{
					ctx->c->pix_fmt = AV_PIX_FMT_NV12;
					av_opt_set(ctx->c->priv_data, "preset", "p1", 0);
					av_opt_set(ctx->c->priv_data, "zerolatency", "1", 0);
					av_opt_set(ctx->c->priv_data, "tune", "ull", 0);
					av_opt_set(ctx->c->priv_data, "rc", "cbr", 0);
					av_opt_set(ctx->c->priv_data, "delay", "0", 0);
					av_opt_set(ctx->c->priv_data, "surfaces", "1", 0);
					av_opt_set(ctx->c->priv_data, "forced-idr", "1", 0);
					if (ctx->hevc)
						av_opt_set(ctx->c->priv_data, "profile", "main", 0);
					// NVENC auto-selects the H.264/HEVC level from the (bounded) bitrate+resolution,
					// so it won't emit the un-decodable level 6.x that software x264 did. Forcing a
					// level string here made avcodec_open2 fail -> software fallback, so we don't.
					// Bounded CBR: keep a busy desktop from spiking the link into stalls.
					int64_t cap = peak_bitrate_cap(ctx);
					ctx->c->bit_rate = cap;
					ctx->c->rc_max_rate = cap;
					ctx->c->rc_min_rate = cap;
					ctx->c->rc_buffer_size = (int)(cap / 4); // ~0.25s VBV -> low latency
					set_codec_params(ctx);

					int ret = avcodec_open2(ctx->c, codec, NULL);
					if (ret == 0)
						using_hw = 1;
					else
					{
						// Elevated to a warning: silent NVENC fallback to software libx264 can't
						// sustain high-res frame rates, which starves the client decoder (gray/
						// repaint). Log the reason so the fallback is visible, not mysterious.
						log_warn("Could not open NVENC codec '%s': %s! Falling back.", nvenc_name,
							av_err2str(ret));
						avcodec_free_context(&ctx->c);
						destroy_scalers(&ctx->scalers);
					}
				}
			}
			else
				log_debug("Could not allocate video codec context for '%s'!", nvenc_name);
		}
		else
			log_debug("Codec '%s' not found!", nvenc_name);
	}
#endif

#ifdef HAS_MEDIAFOUNDATION
	if (ctx->try_mediafoundation && !using_hw)
	{
		codec = avcodec_find_encoder_by_name("h264_mf");
		if (codec)
		{
			ctx->c = avcodec_alloc_context3(codec);
			if (ctx->c)
			{
				Error err = {0};
				init_scalers(
					&ctx->scalers,
					ctx->width_in,
					ctx->height_in,
					ctx->width_out,
					ctx->height_out,
					AV_PIX_FMT_NV12,
					AV_PIX_FMT_NV12,
					NULL,
					&err);
				if (err.code)
				{
					log_warn("Failed to initialize scaler: %s", err.error_str);
					avcodec_free_context(&ctx->c);
				}
				else
				{
					ctx->c->pix_fmt = AV_PIX_FMT_NV12;
					av_opt_set(ctx->c->priv_data, "rate_control", "ld_vbr", 0);
					av_opt_set(ctx->c->priv_data, "scenario", "display_remoting", 0);
					av_opt_set(ctx->c->priv_data, "quality", "100", 0);
					set_codec_params(ctx);
					int ret = avcodec_open2(ctx->c, codec, NULL);
					if (ret == 0)
						using_hw = 1;
					else
					{
						log_debug("Could not open codec: %s!", av_err2str(ret));
						avcodec_free_context(&ctx->c);
						destroy_scalers(&ctx->scalers);
					}
				}
			}
			else
				log_debug("Could not allocate video codec context for 'h264_mf'!");
		}
		else
			log_debug("Codec 'h264_mf' not found!");
	}
#endif

#ifdef HAS_VIDEOTOOLBOX
	if (ctx->try_videotoolbox && !using_hw)
	{
		codec = avcodec_find_encoder_by_name("h264_videotoolbox");
		if (codec)
		{
			ctx->c = avcodec_alloc_context3(codec);
			if (ctx->c)
			{
				Error err = {0};
				init_scalers(
					&ctx->scalers,
					ctx->width_in,
					ctx->height_in,
					ctx->width_out,
					ctx->height_out,
					AV_PIX_FMT_YUV420P,
					AV_PIX_FMT_YUV420P,
					ctx->hw_device_ctx,
					&err);
				if (err.code)
				{
					log_warn("Failed to initialize scaler: %s", err.error_str);
					avcodec_free_context(&ctx->c);
				}
				else
				{
					ctx->c->pix_fmt = AV_PIX_FMT_YUV420P;
					av_opt_set(ctx->c->priv_data, "realtime", "true", 0);
					av_opt_set(ctx->c->priv_data, "allow_sw", "true", 0);
					av_opt_set(ctx->c->priv_data, "profile", "extended", 0);
					av_opt_set(ctx->c->priv_data, "level", "5.2", 0);
					set_codec_params(ctx);
					if (avcodec_open2(ctx->c, codec, NULL) == 0)
						using_hw = 1;
					else
					{
						log_debug("Could not open codec: %s!", av_err2str(ret));
						avcodec_free_context(&ctx->c);
						destroy_scalers(&ctx->scalers);
					}
				}
			}
		}
	}
#endif

	if (!using_hw)
	{
		codec = avcodec_find_encoder_by_name("libx264");
		if (!codec)
		{
			ERROR(err, 1, "Codec 'libx264' not found");
		}

		ctx->c = avcodec_alloc_context3(codec);
		if (!ctx->c)
		{
			ERROR(err, 1, "Could not allocate video codec context");
		}

		init_scalers(
			&ctx->scalers,
			ctx->width_in,
			ctx->height_in,
			ctx->width_out,
			ctx->height_out,
			AV_PIX_FMT_YUV420P,
			AV_PIX_FMT_YUV420P,
			NULL,
			err);
		if (err->code)
		{
			avcodec_free_context(&ctx->c);
			return;
		}

		ctx->c->pix_fmt = AV_PIX_FMT_YUV420P;
		// Sliced multithreading allows all CPU cores to encode slices of a single 4K frame
		// in parallel with zero frame-lookahead latency.
		av_opt_set(ctx->c->priv_data, "preset", "ultrafast", 0);
		av_opt_set(ctx->c->priv_data, "tune", "zerolatency", 0);
		av_opt_set(ctx->c->priv_data, "crf", ctx->usb_link ? "22" : "24", 0);
		av_opt_set(ctx->c->priv_data, "sliced_threads", "1", 0);
		av_opt_set(ctx->c->priv_data, "threads", "0", 0);
		av_opt_set(ctx->c->priv_data, "x264opts", "no-mbtree:sliced-threads=1:sync-lookahead=0:rc-lookahead=0", 0);
		// Cap the H.264 level: Android hardware decoders reject level 6.x (which x264 auto-selects
		// at high res/fps), showing as a black screen even though the stream "connects". 5.2 covers
		// up to ~2K@144 / 4K@60 and is universally decodable.
		av_opt_set(ctx->c->priv_data, "level", "5.2", 0);
		// Capped CRF: keep the quality target, but cap the peak bitrate via VBV so a busy desktop
		// can't burst hundreds of Mbps and stall the link. bit_rate stays 0 so CRF drives quality.
		{
			int64_t cap = peak_bitrate_cap(ctx);
			ctx->c->rc_max_rate = cap;
			ctx->c->rc_buffer_size = (int)(cap / 4);
		}
		ctx->c->thread_type = FF_THREAD_SLICE;
		set_codec_params(ctx);

		ret = avcodec_open2(ctx->c, codec, NULL);
		if (ret < 0)
		{
			avcodec_free_context(&ctx->c);
			ERROR(err, 1, "Could not open codec: %s", av_err2str(ret));
		}
	}

	ctx->st = avformat_new_stream(ctx->oc, NULL);
	avcodec_parameters_from_context(ctx->st->codecpar, ctx->c);

	ctx->pkt = av_packet_alloc();
	if (!ctx->pkt)
		ERROR(err, 1, "Failed to allocate packet");

	int buf_size = 1024 * 1024;
	ctx->buf = av_malloc(buf_size);
	ctx->oc->pb = avio_alloc_context(
		ctx->buf, buf_size, AVIO_FLAG_WRITE, ctx->rust_ctx, NULL, write_video_packet, NULL);
	if (!ctx->oc->pb)
		ERROR(err, 1, "Failed to allocate avio context");

	AVDictionary* opt = NULL;

	// enable writing fragmented mp4
	av_dict_set(&opt, "movflags", "frag_custom+empty_moov+default_base_moof", 0);
	ret = avformat_write_header(ctx->oc, &opt);
	if (ret < 0)
		log_warn("Video: failed to write header!");
	av_dict_free(&opt);

	ctx->codec_name = ctx->c->codec->name;

#ifdef _WIN32
	// Enable multi-threaded color conversion only when no scaling is needed (input res == output
	// res) and the encoder consumes a system-memory NV12/YUV420P frame. Scaling keeps the proven
	// filtergraph (parallel bands would fuzz the scaled seam); hwaccel formats have no CPU CSC.
	{
		const AVPixFmtDescriptor* d = av_pix_fmt_desc_get(ctx->c->pix_fmt);
		if (ctx->width_in == ctx->width_out && ctx->height_in == ctx->height_out && d &&
			!(d->flags & AV_PIX_FMT_FLAG_HWACCEL) &&
			(ctx->c->pix_fmt == AV_PIX_FMT_NV12 || ctx->c->pix_fmt == AV_PIX_FMT_YUV420P))
		{
			pcsc_init(&ctx->pcsc, ctx->width_out, ctx->height_out, ctx->c->pix_fmt);
			if (ctx->pcsc.active)
				log_info(
					"Parallel CSC: %d threads, %dx%d -> %s",
					ctx->pcsc.n,
					ctx->width_out,
					ctx->height_out,
					av_get_pix_fmt_name(ctx->c->pix_fmt));
		}
	}
#endif

	if (av_pix_fmt_desc_get(ctx->c->pix_fmt)->flags & AV_PIX_FMT_FLAG_HWACCEL &&
		ctx->c->hw_frames_ctx)
	{
		const char* pix_fmt_sw =
			av_get_pix_fmt_name(((AVHWFramesContext*)ctx->c->hw_frames_ctx->data)->sw_format);
		log_info(
			"Video: %dx%d@%s pix_fmt: %s (%s)",
			ctx->width_out,
			ctx->height_out,
			ctx->c->codec->name,
			av_get_pix_fmt_name(ctx->c->pix_fmt),
			pix_fmt_sw);
	}
	else
		log_info(
			"Video: %dx%d@%s pix_fmt: %s",
			ctx->width_out,
			ctx->height_out,
			ctx->c->codec->name,
			av_get_pix_fmt_name(ctx->c->pix_fmt));

	ctx->initialized = 1;
}

void destroy_video_encoder(VideoContext* ctx)
{
	if (ctx->initialized)
	{
		av_write_trailer(ctx->oc);
		avio_context_free(&ctx->oc->pb);
		avformat_free_context(ctx->oc);
		avcodec_free_context(&ctx->c);
		av_packet_free(&ctx->pkt);
		av_free(ctx->buf);
		destroy_scalers(&ctx->scalers);
	}
	pcsc_free(&ctx->pcsc); // safe on a zeroed/inactive pcsc
	if (ctx->d3d11_frame)
		av_frame_free(&ctx->d3d11_frame);
	if (ctx->d3d11_frames_ctx)
		av_buffer_unref(&ctx->d3d11_frames_ctx);
#if defined(_WIN32) && defined(HAS_NVENC)
	if (ctx->d3d11_imm)
		ID3D11DeviceContext_Release((ID3D11DeviceContext*)ctx->d3d11_imm);
#endif
	if (ctx->hw_device_ctx)
		av_buffer_unref(&ctx->hw_device_ctx);
	free(ctx);
}

void encode_video_frame(VideoContext* ctx, int millis, Error* err)
{
	int ret;
	AVFrame* frame = ctx->frame;
	if (!frame)
		ERROR(err, 1, "Frame not initialized!");

	frame->pts = millis;

	ret = avcodec_send_frame(ctx->c, frame);
	if (ret < 0)
		ERROR(err, 1, "Error sending a frame for encoding: %s", av_err2str(ret));

	while (ret >= 0)
	{
		ret = avcodec_receive_packet(ctx->c, ctx->pkt);
		if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
			return;
		else if (ret < 0)
		{
			ERROR(err, 1, "Error during encoding");
		}

		av_packet_rescale_ts(ctx->pkt, ctx->c->time_base, ctx->st->time_base);
		av_write_frame(ctx->oc, ctx->pkt);
		av_packet_unref(ctx->pkt);

		// new fragment on every frame for lowest latency
		av_write_frame(ctx->oc, NULL);
	}
}

VideoContext* init_video_encoder(
	void* rust_ctx,
	int width_in,
	int height_in,
	int width_out,
	int height_out,
	int try_vaapi,
	int try_nvenc,
	int try_videotoolbox,
	int try_mediafoundation,
	int usb_link,
	int hevc,
	void* d3d11_device)
{
	VideoContext* ctx = malloc(sizeof(VideoContext));
	ctx->rust_ctx = rust_ctx;
	ctx->d3d11_device = d3d11_device;
	ctx->d3d11_imm = NULL;
	ctx->d3d11_frames_ctx = NULL;
	ctx->d3d11_frame = NULL;
	ctx->width_out = width_out - width_out % 2;
	ctx->height_out = height_out - height_out % 2;
	ctx->width_in = width_in;
	ctx->height_in = height_in;
	ctx->pts = 0;
	ctx->initialized = 0;
	ctx->frame_allocated = 0;
	ctx->try_vaapi = try_vaapi;
	ctx->try_nvenc = try_nvenc;
	ctx->try_videotoolbox = try_videotoolbox;
	ctx->try_mediafoundation = try_mediafoundation;
	ctx->usb_link = usb_link;
	ctx->hevc = hevc;
	ctx->codec_name = NULL;
	ctx->hw_device_ctx = NULL;

	// make sure all scalers are zero initialized so that destroy can always be called
	memset(&ctx->scalers, 0, sizeof(Scalers));
	memset(&ctx->pcsc, 0, sizeof(ParallelCsc));
	return ctx;
}

// Name of the encoder actually in use ("h264_nvenc", "hevc_nvenc", "libx264", ...) or "none"
// before open_video succeeds. Lets Rust confirm HW encode engaged and report the active codec.
const char* video_encoder_name(VideoContext* ctx)
{
	return (ctx && ctx->codec_name) ? ctx->codec_name : "none";
}

#if defined(_WIN32) && defined(HAS_NVENC)
// Spike (docs/gpu-zero-copy-plan.md): can this ffmpeg hand a GPU-resident D3D11 texture
// straight to h264_nvenc and encode it, with sw_format BGRA (pure zero-copy) or NV12
// (needs GPU CSC first)? Self-contained — uses ffmpeg's own D3D11 device and a pool frame,
// so it needs no external device/texture. Returns 0 on full success; writes a status line.
int spike_d3d11_nvenc(int use_nv12, char* out, int out_len)
{
	const char* fmt_name = use_nv12 ? "nv12" : "bgra";
	AVBufferRef* dev = NULL;
	AVBufferRef* frames = NULL;
	AVCodecContext* c = NULL;
	AVFrame* f = NULL;
	AVPacket* pkt = NULL;
	int rc = 1;

	int r = av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_D3D11VA, NULL, NULL, 0);
	if (r < 0)
	{
		snprintf(out, out_len, "[%s] av_hwdevice_ctx_create(D3D11VA) failed: %s", fmt_name,
			av_err2str(r));
		goto done;
	}

	frames = av_hwframe_ctx_alloc(dev);
	if (!frames)
	{
		snprintf(out, out_len, "[%s] av_hwframe_ctx_alloc failed", fmt_name);
		goto done;
	}
	AVHWFramesContext* fc = (AVHWFramesContext*)frames->data;
	fc->format = AV_PIX_FMT_D3D11;
	fc->sw_format = use_nv12 ? AV_PIX_FMT_NV12 : AV_PIX_FMT_BGRA;
	fc->width = 1920;
	fc->height = 1080;
	fc->initial_pool_size = 2;
	// nvenc input textures must be render-target-capable; the decode default won't register.
	AVD3D11VAFramesContext* d3dfc = (AVD3D11VAFramesContext*)fc->hwctx;
	d3dfc->BindFlags = D3D11_BIND_RENDER_TARGET;
	r = av_hwframe_ctx_init(frames);
	if (r < 0)
	{
		snprintf(out, out_len, "[%s] av_hwframe_ctx_init failed: %s", fmt_name, av_err2str(r));
		goto done;
	}

	const AVCodec* codec = avcodec_find_encoder_by_name("h264_nvenc");
	if (!codec)
	{
		snprintf(out, out_len, "[%s] h264_nvenc not found", fmt_name);
		goto done;
	}
	c = avcodec_alloc_context3(codec);
	if (!c)
	{
		snprintf(out, out_len, "[%s] avcodec_alloc_context3 failed", fmt_name);
		goto done;
	}
	c->width = 1920;
	c->height = 1080;
	c->pix_fmt = AV_PIX_FMT_D3D11;
	c->time_base = (AVRational){1, 1000};
	c->framerate = (AVRational){60, 1};
	c->hw_frames_ctx = av_buffer_ref(frames);
	av_opt_set(c->priv_data, "preset", "p1", 0);
	av_opt_set(c->priv_data, "tune", "ull", 0);
	av_opt_set(c->priv_data, "zerolatency", "1", 0);
	r = avcodec_open2(c, codec, NULL);
	if (r < 0)
	{
		snprintf(out, out_len, "[%s] avcodec_open2(h264_nvenc,D3D11) failed: %s", fmt_name,
			av_err2str(r));
		goto done;
	}

	// Ship path (design A): submit our OWN external texture as frame->data[0], not a pool
	// frame. Create it on nvenc's device with render-target bind flags (what we'll CopyResource
	// the DXGI-duplicated frame into, then ReleaseFrame immediately).
	AVHWDeviceContext* devctx = (AVHWDeviceContext*)dev->data;
	AVD3D11VADeviceContext* d3ddev = (AVD3D11VADeviceContext*)devctx->hwctx;
	D3D11_TEXTURE2D_DESC td;
	memset(&td, 0, sizeof(td));
	td.Width = 1920;
	td.Height = 1080;
	td.MipLevels = 1;
	td.ArraySize = 1;
	td.Format = use_nv12 ? DXGI_FORMAT_NV12 : DXGI_FORMAT_B8G8R8A8_UNORM;
	td.SampleDesc.Count = 1;
	td.Usage = D3D11_USAGE_DEFAULT;
	td.BindFlags = D3D11_BIND_RENDER_TARGET;
	ID3D11Texture2D* ext_tex = NULL;
	HRESULT hr = ID3D11Device_CreateTexture2D(d3ddev->device, &td, NULL, &ext_tex);
	if (FAILED(hr))
	{
		snprintf(out, out_len, "[%s] nvenc opened but CreateTexture2D(external) failed: 0x%08lx",
			fmt_name, (unsigned long)hr);
		goto done;
	}

	f = av_frame_alloc();
	f->format = AV_PIX_FMT_D3D11;
	f->width = 1920;
	f->height = 1080;
	f->hw_frames_ctx = av_buffer_ref(frames);
	f->data[0] = (uint8_t*)ext_tex;
	f->data[1] = (uint8_t*)(intptr_t)0; // subresource / array index
	f->pts = 0;
	pkt = av_packet_alloc();
	r = avcodec_send_frame(c, f);
	if (r < 0)
	{
		snprintf(out, out_len, "[%s] nvenc opened but send_frame(external tex) failed: %s",
			fmt_name, av_err2str(r));
		ID3D11Texture2D_Release(ext_tex);
		goto done;
	}
	int got = 0;
	while (avcodec_receive_packet(c, pkt) == 0)
	{
		got += pkt->size;
		av_packet_unref(pkt);
	}
	avcodec_send_frame(c, NULL); // flush
	while (avcodec_receive_packet(c, pkt) == 0)
	{
		got += pkt->size;
		av_packet_unref(pkt);
	}
	ID3D11Texture2D_Release(ext_tex);
	snprintf(out, out_len, "[%s] OK: external D3D11 texture -> nvenc encoded (bytes=%d)", fmt_name,
		got);
	rc = 0;

done:
	if (pkt)
		av_packet_free(&pkt);
	if (f)
		av_frame_free(&f);
	if (c)
		avcodec_free_context(&c);
	if (frames)
		av_buffer_unref(&frames);
	if (dev)
		av_buffer_unref(&dev);
	return rc;
}
#endif

// Free the parallel-CSC contexts + output frame. Cross-platform; safe on an inactive/zeroed pcsc.
void pcsc_free(ParallelCsc* p)
{
	for (int i = 0; i < PCSC_MAX_SLICES; i++)
	{
		if (p->sws[i])
		{
			sws_freeContext(p->sws[i]);
			p->sws[i] = NULL;
		}
	}
	if (p->frame)
		av_frame_free(&p->frame);
	p->active = 0;
}

#ifdef _WIN32
// Set up N even-height bands and the reusable output frame. Leaves p->active=0 on any failure so
// the caller transparently falls back to the filtergraph.
static void pcsc_init(ParallelCsc* p, int width, int height, enum AVPixelFormat dst_fmt)
{
	memset(p, 0, sizeof(*p));
	p->src_fmt = AV_PIX_FMT_NONE;
	int n = av_cpu_count();
	if (n > PCSC_MAX_SLICES)
		n = PCSC_MAX_SLICES;
	if (n < 1)
		n = 1;
	// Bands must be at least 2 rows and split on even boundaries (chroma is 2x subsampled).
	while (n > 1 && (height / n) < 2)
		n--;
	int base = (height / n) & ~1;
	if (base < 2)
	{
		n = 1;
		base = height;
	}
	p->band_y[0] = 0;
	for (int i = 1; i < n; i++)
		p->band_y[i] = base * i;
	p->band_y[n] = height; // last band absorbs the (even) remainder
	p->n = n;
	p->width = width;
	p->height = height;
	p->dst_fmt = dst_fmt;

	p->frame = av_frame_alloc();
	if (!p->frame)
		return;
	p->frame->format = dst_fmt;
	p->frame->width = width;
	p->frame->height = height;
	if (av_frame_get_buffer(p->frame, 0) < 0)
	{
		av_frame_free(&p->frame);
		return;
	}
	p->active = 1;
}

// (Re)build one CSC SwsContext per band for the given source format. Cached; only rebuilds if the
// source format changes (it doesn't within a session). Returns 1 on success.
static int pcsc_build(ParallelCsc* p, enum AVPixelFormat src_fmt)
{
	if (p->src_fmt == src_fmt && p->sws[0])
		return 1;
	for (int i = 0; i < p->n; i++)
	{
		if (p->sws[i])
		{
			sws_freeContext(p->sws[i]);
			p->sws[i] = NULL;
		}
	}
	for (int i = 0; i < p->n; i++)
	{
		int bh = p->band_y[i + 1] - p->band_y[i];
		p->sws[i] = sws_getContext(
			p->width, bh, src_fmt, p->width, bh, p->dst_fmt, SWS_POINT, NULL, NULL, NULL);
		if (!p->sws[i])
			return 0;
	}
	p->src_fmt = src_fmt;
	return 1;
}

typedef struct PcscSlice
{
	struct SwsContext* sws;
	const uint8_t* src;
	int src_stride;
	uint8_t* dst[4];
	int dst_stride[4];
	int band_h;
} PcscSlice;

static DWORD WINAPI pcsc_worker(void* arg)
{
	PcscSlice* s = (PcscSlice*)arg;
	const uint8_t* src[4] = {s->src, NULL, NULL, NULL};
	int src_stride[4] = {s->src_stride, 0, 0, 0};
	sws_scale(s->sws, src, src_stride, 0, s->band_h, s->dst, s->dst_stride);
	return 0;
}

// Convert one full frame into p->frame using N threads. Returns 1 on success, 0 to fall back.
static int pcsc_convert(ParallelCsc* p, const uint8_t* src, int src_stride, enum AVPixelFormat src_fmt)
{
	if (!pcsc_build(p, src_fmt))
		return 0;
	PcscSlice slices[PCSC_MAX_SLICES];
	HANDLE th[PCSC_MAX_SLICES];
	AVFrame* f = p->frame;
	// NV12 has 2 planes (Y + interleaved UV), YUV420P has 3 (Y + U + V); both subsample chroma
	// vertically by 2, so chroma plane rows are offset by y/2.
	int nplanes = (p->dst_fmt == AV_PIX_FMT_NV12) ? 2 : 3;
	for (int i = 0; i < p->n; i++)
	{
		int y = p->band_y[i];
		int bh = p->band_y[i + 1] - y;
		PcscSlice* s = &slices[i];
		s->sws = p->sws[i];
		s->src = src + (size_t)y * src_stride;
		s->src_stride = src_stride;
		s->band_h = bh;
		for (int pl = 0; pl < 4; pl++)
		{
			s->dst[pl] = NULL;
			s->dst_stride[pl] = 0;
		}
		s->dst[0] = f->data[0] + (size_t)y * f->linesize[0];
		s->dst_stride[0] = f->linesize[0];
		for (int pl = 1; pl < nplanes; pl++)
		{
			s->dst[pl] = f->data[pl] + (size_t)(y / 2) * f->linesize[pl];
			s->dst_stride[pl] = f->linesize[pl];
		}
		th[i] = CreateThread(NULL, 0, pcsc_worker, s, 0, NULL);
		if (!th[i])
			pcsc_worker(s); // thread creation failed: run this band inline
	}
	for (int i = 0; i < p->n; i++)
	{
		if (th[i])
		{
			WaitForSingleObject(th[i], INFINITE);
			CloseHandle(th[i]);
		}
	}
	return 1;
}
#endif // _WIN32

#if defined(_WIN32) && defined(HAS_NVENC)
// Zero-copy fill: copy the capturer's GPU texture (same device) into an nvenc D3D11 pool frame
// and point ctx->frame at it. No CPU touch of pixels. `src_texture` stays owned by the caller.
void fill_d3d11(VideoContext* ctx, void* src_texture, int src_subresource, Error* err)
{
	ctx->frame = NULL;
	if (!ctx->d3d11_frames_ctx || !ctx->d3d11_imm)
		ERROR(err, 1, "fill_d3d11 called without a D3D11 zero-copy encoder");
	if (!ctx->d3d11_frame)
	{
		ctx->d3d11_frame = av_frame_alloc();
		if (!ctx->d3d11_frame)
			ERROR(err, 1, "Failed to allocate D3D11 frame");
	}
	av_frame_unref(ctx->d3d11_frame);
	int ret = av_hwframe_get_buffer(ctx->d3d11_frames_ctx, ctx->d3d11_frame, 0);
	if (ret < 0)
		ERROR(err, 1, "av_hwframe_get_buffer (D3D11) failed: %s", av_err2str(ret));

	ID3D11Texture2D* dst = (ID3D11Texture2D*)ctx->d3d11_frame->data[0];
	UINT dst_index = (UINT)(intptr_t)ctx->d3d11_frame->data[1];
	ID3D11DeviceContext_CopySubresourceRegion(
		(ID3D11DeviceContext*)ctx->d3d11_imm,
		(ID3D11Resource*)dst,
		dst_index,
		0,
		0,
		0,
		(ID3D11Resource*)src_texture,
		(UINT)src_subresource,
		NULL);
	ctx->frame = ctx->d3d11_frame;
}

// 1 if the zero-copy D3D11 encoder is active, 0 if the CPU/NV12 path is in use.
int video_encoder_is_zero_copy(VideoContext* ctx)
{
	return (ctx && ctx->d3d11_frames_ctx) ? 1 : 0;
}
#endif

void fill_bgr0(VideoContext* ctx, const void* data, int stride, Error* err)
{
	ctx->frame = NULL;
#ifdef _WIN32
	if (ctx->pcsc.active &&
		pcsc_convert(&ctx->pcsc, (const uint8_t*)data, stride, AV_PIX_FMT_BGR0))
	{
		ctx->frame = ctx->pcsc.frame;
		return;
	}
#endif
	ScaleContext* scaler = &ctx->scalers.bgr0;
	scaler->frame_in->data[0] = (uint8_t*)data;
	scaler->frame_in->linesize[0] = stride;

	scale_frame(scaler, err);
	OK_OR_ABORT(err)
	ctx->frame = scaler->frame_out;
}

void fill_rgb(VideoContext* ctx, const void* data, Error* err)
{
	ctx->frame = NULL;
#ifdef _WIN32
	if (ctx->pcsc.active &&
		pcsc_convert(&ctx->pcsc, (const uint8_t*)data, ctx->width_in * 3, AV_PIX_FMT_RGB24))
	{
		ctx->frame = ctx->pcsc.frame;
		return;
	}
#endif
	ScaleContext* scaler = &ctx->scalers.rgb;
	scaler->frame_in->data[0] = (uint8_t*)data;
	scaler->frame_in->linesize[0] = ctx->width_in * 3;

	scale_frame(scaler, err);
	OK_OR_ABORT(err)
	ctx->frame = scaler->frame_out;
}

void fill_rgb0(VideoContext* ctx, const void* data, Error* err)
{
	ctx->frame = NULL;
#ifdef _WIN32
	if (ctx->pcsc.active &&
		pcsc_convert(&ctx->pcsc, (const uint8_t*)data, ctx->width_in * 4, AV_PIX_FMT_RGB0))
	{
		ctx->frame = ctx->pcsc.frame;
		return;
	}
#endif
	ScaleContext* scaler = &ctx->scalers.rgb0;
	scaler->frame_in->data[0] = (uint8_t*)data;
	scaler->frame_in->linesize[0] = ctx->width_in * 4;

	scale_frame(scaler, err);
	OK_OR_ABORT(err)
	ctx->frame = scaler->frame_out;
}
