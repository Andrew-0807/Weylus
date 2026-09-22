package com.weylus.shell

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.MediaCodec
import android.media.MediaFormat
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Display
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import java.io.ByteArrayOutputStream
import java.net.URI
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Native HEVC/H.264-decode path (BUILD-SPEC perf-ladder rung 4). Connects the EXISTING Weylus wire
 * protocol, demuxes the fMP4 stream by hand, feeds access units to the hardware MediaCodec, and
 * renders straight to a SurfaceView — the whole point is to beat the WebView's ~30fps and log the
 * rendered FPS so it can be compared with `adb logcat -s WeylusPerf`. Sends `codec:hevc` in Config
 * and picks the decoder from the init segment (hvcC → HEVC, avcC → H.264).
 *
 * Input: touch/pen/mouse on the SurfaceView are forwarded as the SAME `PointerEvent` JSON the
 * browser sends (normalized [0,1] over the video rect). The surface fills the screen and the host
 * drives the virtual display to the tablet's native mode, so the aspect matches and touchX/viewW
 * is the correct normalized coord (see setupTouchInput).
 *
 * Reconnects on its own: the WS dropping (cable out, tablet asleep, host restarted) schedules a
 * backoff retry that rebuilds the decoder for the fresh init segment. Launched with no `url` extra
 * (the LAUNCHER icon) it reuses the last address MainActivity saved, or hands off to MainActivity
 * for the address dialog.
 */
class NativeStreamActivity : Activity() {

    companion object {
        private const val TAG = "WeylusNative"
        private const val PERF_TAG = "WeylusPerf"
        // Read from avcC in practice; only a fallback ceiling.
        private const val DEFAULT_NAL_LENGTH_SIZE = 4
    }

    private lateinit var surfaceView: SurfaceView
    private var ws: WebSocket? = null
    private var decoder: Decoder? = null
    private var capId = 0  // capturable index; override via --ei cap N (default 0 = primary display)
    // Requested stream geometry. Defaults to the tablet's native panel mode (queried in onCreate)
    // so the host auto-drives the virtual display to match; override via --ei w/h/fps.
    private var maxW = 2560
    private var maxH = 1440
    private var fps = 90
    // The tablet's real panel mode, reported to the host so its auto-resolution sets the virtual
    // display to native res @ native refresh — otherwise the source sits at a low refresh and caps
    // the achievable fps regardless of encoder/cable headroom.
    private var nativeW = 2560
    private var nativeH = 1440
    private var nativeRefresh = 90
    private var codec = "hevc"  // override via --es codec h264 (h264_nvenc encodes faster than hevc)
    // Off by default: capturing the cursor triggers the host's per-frame GDI cursor draw which
    // roughly halves fps. Enable when you need to see the PC cursor: --ei cursor 1.
    private var captureCursor = false
    private var powerSaveReceiver: android.content.BroadcastReceiver? = null
    // `?capturable=<name|index>` from the URL (same hint the web client honors), or --es caphint.
    // The host's zero-touch launch points us at the virtual display this way.
    private var capHint: String? = null

    // Reconnect state. All of it is touched on the main thread only.
    private val handler = Handler(Looper.getMainLooper())
    private var wsUrl = ""
    private var reconnectDelayMs = 500L
    private var stopping = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        surfaceView = SurfaceView(this)
        setContentView(surfaceView)
        setupTouchInput()

        // REUSE the WebView shell's exact perf flags — they matter for the fps target.
        setupWindowFlags()
        PerfMode.apply(this)
        powerSaveReceiver = PerfMode.watchPowerSave(this) { }

        // Launcher start has no `url` extra: reuse the address MainActivity remembered, else hand
        // off to MainActivity, which owns the address dialog (we have no equivalent).
        val prefs = getSharedPreferences("weylus_shell_prefs", Context.MODE_PRIVATE)
        val url = intent.getStringExtra("url")?.takeIf { it.isNotEmpty() }
            ?: prefs.getString("last_url", null)
        if (url.isNullOrEmpty()) {
            Log.i(TAG, "No url extra and no saved address; falling back to MainActivity.")
            startActivity(Intent(this, MainActivity::class.java))
            finish()
            return
        }
        prefs.edit().putString("last_url", url).apply()
        // Query the tablet's native panel mode (landscape-normalized) so the host can drive the
        // virtual display to match. supportedModes gives the max refresh at the native resolution.
        var panelHz = nativeRefresh
        PerfMode.displayOf(this)?.let { d ->
            val cur = d.mode
            nativeW = maxOf(cur.physicalWidth, cur.physicalHeight)
            nativeH = minOf(cur.physicalWidth, cur.physicalHeight)
            panelHz = d.supportedModes
                .filter { it.physicalWidth == cur.physicalWidth && it.physicalHeight == cur.physicalHeight }
                .maxByOrNull { it.refreshRate }?.refreshRate?.let { Math.round(it) } ?: panelHz
        }
        // Measured: the MTT VDD delivers ~half its advertised refresh to the capture API. So
        // over-drive the virtual-display mode to ~2x the panel (capped at the VDD's max advertised
        // 244Hz) to actually reach the panel's real rate. fps stays the panel rate (the tablet's
        // true present max); the VDD after over-drive supplies ~that many unique frames.
        nativeRefresh = minOf(244, panelHz * 2)
        // No readability downscale here (the web client's readable_mode): it was silently reporting
        // the reduced size as native_*, so the host drove the virtual display to 2280x1608 on a
        // 3000x2120 panel. Report the real panel mode; --ei w/h still scales the request down, but
        // keep them equal to the display mode or the host loses its D3D11 zero-copy path.
        capId = intent.getIntExtra("cap", 0)
        val q = runCatching { Uri.parse(url) }.getOrNull()
        capHint = intent.getStringExtra("caphint") ?: q?.getQueryParameter("capturable")
        // The zero-touch launch carries the PC-side Profile as ?w/?h (ts/lib.ts honors them too).
        // When present the PC owns the size, so report it as native_* as well — the display mode
        // and the requested video size have to stay equal or the host drops its zero-copy path.
        val qw = q?.getQueryParameter("w")?.toIntOrNull()
        val qh = q?.getQueryParameter("h")?.toIntOrNull()
        if (qw != null && qh != null && qw > 0 && qh > 0) { nativeW = qw; nativeH = qh }
        maxW = intent.getIntExtra("w", nativeW)
        maxH = intent.getIntExtra("h", nativeH)
        // Request the over-drive rate (not the panel rate): the host's frame-rate pacing would
        // otherwise beat against the ~half-rate VDD and clip delivered frames. The tablet still
        // only presents at its panel refresh; extra requested headroom just avoids the gate.
        fps = intent.getIntExtra("fps", nativeRefresh)
        // Override the refresh reported to the host (drives the virtual-display mode): --ei refresh N.
        nativeRefresh = intent.getIntExtra("refresh", nativeRefresh)
        codec = intent.getStringExtra("codec") ?: "hevc"
        captureCursor = intent.getIntExtra("cursor", 0) == 1
        wsUrl = toWsUrl(url)
        Log.i(TAG, "Native stream connecting to $wsUrl (cap=$capId hint=$capHint " +
            "${maxW}x${maxH}@$fps native=${nativeW}x${nativeH}@$nativeRefresh)")

        surfaceView.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {
                // The surface can be destroyed+recreated under us (notably the launch-time
                // orientation rotation when the tablet starts in portrait), so rebind the decoder
                // to the current surface rather than capturing one snapshot. Start the WS the first
                // time we get a surface.
                if (decoder == null) {
                    decoder = Decoder(holder.surface)
                    connect(wsUrl)
                } else {
                    decoder!!.setSurface(holder.surface)
                }
            }

            override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, ht: Int) {}
            override fun surfaceDestroyed(holder: SurfaceHolder) {
                decoder?.setSurface(null)
            }
        })
    }

    // --- input: touch/pen/mouse -> browser-compatible PointerEvent JSON ------
    // The surface fills the screen and (auto-resolution) the source aspect matches the panel, so
    // touchX/viewWidth is the normalized coord the host expects — same [0,1] mapping the browser
    // sends. ponytail: assumes no letterbox (native-res path). Ceiling: with Force-16:9 or an
    // aspect mismatch the video is pillarboxed and touches would be offset; would then need the
    // real video rect. Hover (stylus-not-touching) and pen tilt are omitted for now.
    @SuppressLint("ClickableViewAccessibility")
    private fun setupTouchInput() {
        surfaceView.setOnTouchListener { v, event -> handleMotion(v, event); true }
    }

    private fun handleMotion(v: View, event: MotionEvent) {
        val sock = ws ?: return
        val w = v.width.toFloat().coerceAtLeast(1f)
        val h = v.height.toFloat().coerceAtLeast(1f)
        when (event.actionMasked) {
            // button/buttons: down = pressed(1), move = held(buttons only), up/cancel = released.
            MotionEvent.ACTION_MOVE ->
                for (i in 0 until event.pointerCount)
                    sock.send(pointerJson("pointermove", event, i, w, h, false, true))
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN ->
                sock.send(pointerJson("pointerdown", event, event.actionIndex, w, h, true, true))
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP ->
                sock.send(pointerJson("pointerup", event, event.actionIndex, w, h, true, false))
            MotionEvent.ACTION_CANCEL ->
                sock.send(pointerJson("pointercancel", event, event.actionIndex, w, h, false, false))
        }
    }

    // Mirror ts/lib.ts PEvent: normalized x/y, bitflag button/buttons, pointer_type string.
    private fun pointerJson(
        type: String, e: MotionEvent, i: Int, w: Float, h: Float,
        buttonDown: Boolean, held: Boolean,
    ): String {
        val nx = (e.getX(i) / w).coerceIn(0f, 1f)
        val ny = (e.getY(i) / h).coerceIn(0f, 1f)
        val tool = e.getToolType(i)
        val ptype = when (tool) {
            MotionEvent.TOOL_TYPE_STYLUS, MotionEvent.TOOL_TYPE_ERASER -> "pen"
            MotionEvent.TOOL_TYPE_MOUSE -> "mouse"
            else -> "touch"
        }
        // Button bitflags (protocol.rs Button): PRIMARY=1, ERASER=32.
        val bit = if (tool == MotionEvent.TOOL_TYPE_ERASER) 32 else 1
        val button = if (buttonDown) bit else 0
        val buttons = if (held) bit else 0
        val pressure = e.getPressure(i).coerceIn(0f, 1f)
        val primary = e.getPointerId(i) == 0
        val ts = e.eventTime * 1000  // browser sends microseconds
        return """{"PointerEvent":{"event_type":"$type","pointer_id":${e.getPointerId(i)},""" +
            """"timestamp":$ts,"is_primary":$primary,"pointer_type":"$ptype",""" +
            """"button":$button,"buttons":$buttons,"x":$nx,"y":$ny,"pressure":$pressure,""" +
            """"tilt_x":0,"tilt_y":0,"twist":0,"width":0.0,"height":0.0}}"""
    }

    /**
     * launchMode=singleTask: a second `am start` (the host re-launching us in a newly chosen
     * profile) reuses this instance, so the new extras would otherwise be ignored. Re-run onCreate
     * with them.
     */
    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        val url = intent?.getStringExtra("url")
        if (url.isNullOrEmpty() || runCatching { toWsUrl(url) }.getOrNull() == wsUrl) return
        setIntent(intent)
        recreate()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) hideSystemBars()
    }

    override fun onResume() {
        super.onResume()
        PerfMode.apply(this)
        // Coming back from sleep the socket is usually already dead; don't sit out the backoff.
        // decoder == null means onCreate's surfaceCreated hasn't run yet, which does the first connect.
        if (ws == null && decoder != null && !stopping) {
            reconnectDelayMs = 500L
            restart()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        stopping = true
        handler.removeCallbacksAndMessages(null)
        powerSaveReceiver?.let { runCatching { unregisterReceiver(it) } }
        powerSaveReceiver = null
        ws?.close(1000, null)
        decoder?.release()
    }

    // --- host URL -> ws URL -------------------------------------------------
    // "http://127.0.0.1:1701/?role=drawing&..." -> "ws://127.0.0.1:1701/ws?role=drawing&..."
    private fun toWsUrl(httpUrl: String): String {
        val uri = URI(httpUrl)
        val authority = uri.authority ?: "${uri.host}:${uri.port}"
        val query = uri.rawQuery?.let { "?$it" } ?: ""
        return "ws://$authority/ws$query"
    }

    // --- WebSocket ----------------------------------------------------------
    private fun connect(wsUrl: String) {
        val client = OkHttpClient.Builder()
            .pingInterval(20, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .build()
        val req = Request.Builder().url(wsUrl).build()
        ws = client.newWebSocket(req, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                handler.post { reconnectDelayMs = 500L }
                // The server's capturable list is empty until GetCapturableList is called;
                // Config's capturable_id indexes into it, so ask FIRST, then send Config on the
                // CapturableList reply (mirrors the web client). Otherwise: "invalid id 0".
                webSocket.send(""""GetCapturableList"""")
                Log.i(TAG, "WS open, requested capturable list")
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                // Bare JSON strings: "ConfigOk" then "NewVideo". Everything after is binary fMP4.
                Log.i(TAG, "WS text: $text")
                if (text.contains("CapturableList")) {
                    resolveCapId(text)
                    // capturable_id 0 = first entry = primary display. Windows host => no uinput_support.
                    val config = """{"Config":{"capturable_id":$capId,"capture_cursor":$captureCursor,""" +
                        """"max_width":$maxW,"max_height":$maxH,"client_name":"native","frame_rate":$fps.0,""" +
                        """"native_width":$nativeW,"native_height":$nativeH,"native_refresh":$nativeRefresh,""" +
                        """"restore_cursor":false,"codec":"$codec"}}"""
                    webSocket.send(config)
                    Log.i(TAG, "sent Config")
                }
            }

            override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                decoder?.onBytes(bytes.toByteArray())
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                Log.e(TAG, "WS failure", t)
                scheduleReconnect(webSocket)
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                Log.i(TAG, "WS closed $code $reason")
                scheduleReconnect(webSocket)
            }
        })
    }

    /**
     * Pick the capturable by `?capturable=` name/index, mirroring match_capturable in ts/lib.ts.
     * An explicit `--ei cap N` wins (that is how the perf scripts target a display).
     */
    private fun resolveCapId(listJson: String) {
        val hint = capHint ?: return
        if (intent.hasExtra("cap")) return
        hint.toIntOrNull()?.let { capId = it; return }
        val names = runCatching {
            org.json.JSONObject(listJson).getJSONArray("CapturableList")
        }.getOrNull() ?: return
        for (i in 0 until names.length()) {
            if (names.getString(i).contains(hint, ignoreCase = true)) {
                capId = i
                Log.i(TAG, "capturable '$hint' -> index $i (${names.getString(i)})")
                return
            }
        }
        Log.w(TAG, "capturable '$hint' not in list; staying on index $capId")
    }

    /**
     * The socket died (cable out, host restarted, tablet slept). Rebuild everything after a
     * backoff: the fresh stream starts with its own init segment, which the existing [Decoder]
     * would ignore, so it is replaced rather than reused.
     */
    private fun scheduleReconnect(from: WebSocket) = handler.post {
        if (stopping || from !== ws) return@post  // already retrying, or a stale listener
        ws = null
        handler.postDelayed({
            if (stopping || isFinishing || isDestroyed) return@postDelayed
            restart()
        }, reconnectDelayMs)
        reconnectDelayMs = (reconnectDelayMs * 2).coerceAtMost(5000L)
    }

    private fun restart() {
        Log.i(TAG, "reconnecting to $wsUrl")
        handler.removeCallbacksAndMessages(null)
        ws?.close(1000, null)
        ws = null
        decoder?.release()
        decoder = Decoder(surfaceView.holder.surface)
        connect(wsUrl)
    }

    private fun setupWindowFlags() {
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.attributes.layoutInDisplayCutoutMode =
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        }
        hideSystemBars()
    }

    private fun hideSystemBars() {
        window.decorView.post {
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    window.setDecorFitsSystemWindows(false)
                    window.insetsController?.let { controller ->
                        controller.hide(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
                        controller.systemBarsBehavior =
                            WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                    }
                } else {
                    @Suppress("DEPRECATION")
                    window.decorView.systemUiVisibility = (
                        View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            or View.SYSTEM_UI_FLAG_FULLSCREEN
                            or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    )
                }
            } catch (e: Exception) {
                e.printStackTrace()
            }
        }
    }
}

/**
 * Owns the fMP4 byte accumulator, the box parser, the MediaCodec and the output-draining thread.
 * One instance per Surface; call [onBytes] with each WS binary chunk and [release] on teardown.
 */
private class Decoder(initialSurface: android.view.Surface) {

    private companion object {
        const val TAG = "WeylusNative"
        const val PERF_TAG = "WeylusPerf"
    }

    // WS binary frames split fMP4 boxes arbitrarily; buffer until a whole top-level box is present.
    private val accum = ByteArrayOutputStream()
    private var nalLengthSize = 4

    // The live render surface; may be swapped when the SurfaceView is recreated (rotation). The
    // codec format is parsed once from the init segment and cached so we can (re)configure whenever
    // a valid surface is available — decoupling "got the params" from "got a surface".
    @Volatile private var surface: android.view.Surface? = initialSurface
    private var pendingFormat: MediaFormat? = null
    private var pendingMime: String? = null

    private var codec: MediaCodec? = null
    private var started = false
    private var width = 2560
    private var height = 1440

    // Access units parsed from mdat, waiting for a codec input buffer. Drained on the render thread.
    private val pending = ConcurrentLinkedQueue<ByteArray>()
    @Volatile private var running = true

    // perf counters
    @Volatile private var rendered = 0L
    @Volatile private var decodedIn = 0L
    private var lastLogNs = System.nanoTime()
    private var renderedAtLastLog = 0L
    private var decodedAtLastLog = 0L

    private var renderThread: Thread? = null

    @Synchronized
    fun onBytes(chunk: ByteArray) {
        accum.write(chunk)
        parseBoxes()
    }

    // Parse as many complete top-level boxes as the accumulator currently holds.
    private fun parseBoxes() {
        var buf = accum.toByteArray()
        var offset = 0
        while (buf.size - offset >= 8) {
            val size = readU32(buf, offset).toInt()
            if (size < 8) {
                // 0 = "to end of file" or a 64-bit largesize — not expected in this stream. Bail
                // out of this pass; treat remaining bytes as a fresh accumulator to avoid a stall.
                Log.w(TAG, "Unexpected box size=$size at offset=$offset; skipping remainder")
                break
            }
            if (buf.size - offset < size) break // incomplete box; wait for more bytes
            val type = String(buf, offset + 4, 4, Charsets.US_ASCII)
            handleBox(type, buf, offset, size)
            offset += size
        }
        if (offset > 0) {
            val remaining = buf.copyOfRange(offset, buf.size)
            accum.reset()
            accum.write(remaining)
        }
    }

    private fun handleBox(type: String, buf: ByteArray, offset: Int, size: Int) {
        when (type) {
            "moov" -> {
                // Init segment: prefer hvcC (HEVC), fall back to avcC (H.264). Scan moov bytes for
                // the fourcc — robust against FullBox headers (stsd: +8) and SampleEntry headers
                // (avc1/hvc1: +78) that trip exact box-path walking. Payload starts 4 bytes after.
                val stop = offset + size
                val hvcc = findFourcc(buf, offset + 8, stop, "hvcC")
                if (hvcc >= 0) { configureFromHvcc(buf, hvcc + 4); return }
                val avcc = findFourcc(buf, offset + 8, stop, "avcC")
                if (avcc >= 0) { configureFromAvcc(buf, avcc + 4); return }
                Log.e(TAG, "moov has neither hvcC nor avcC")
            }
            "moof" -> {
                // The mdat with this fragment's samples immediately follows moof at the top level;
                // parseBoxes will hand us the "mdat" box next. Nothing to do here.
            }
            "mdat" -> {
                queueAccessUnit(buf, offset + 8, offset + size)
            }
            // ftyp, styp, sidx etc. are irrelevant to decode.
        }
    }

    // avcC payload (ISO 14496-15): configVersion(1) profile(1) compat(1) level(1)
    // 0b111111 + lengthSizeMinusOne(2 bits) | 0b111 + numSPS(5 bits) | [len(2)+SPS]* |
    // numPPS(1) | [len(2)+PPS]*
    private fun configureFromAvcc(buf: ByteArray, start: Int) {
        if (started || pendingFormat != null) return
        var p = start
        p += 4 // configVersion, profile, compat, level
        nalLengthSize = (buf[p].toInt() and 0x03) + 1
        p += 1
        val numSps = buf[p].toInt() and 0x1F
        p += 1
        val sps = ArrayList<ByteArray>()
        repeat(numSps) {
            val len = readU16(buf, p); p += 2
            sps.add(buf.copyOfRange(p, p + len)); p += len
        }
        val numPps = buf[p].toInt() and 0xFF
        p += 1
        val pps = ArrayList<ByteArray>()
        repeat(numPps) {
            val len = readU16(buf, p); p += 2
            pps.add(buf.copyOfRange(p, p + len)); p += len
        }
        if (sps.isEmpty() || pps.isEmpty()) {
            Log.e(TAG, "avcC missing SPS/PPS (sps=${sps.size} pps=${pps.size})")
            return
        }
        // Parse width/height out of the SPS so we configure the right dimensions.
        parseSpsDimensions(sps[0])?.let { (w, h) -> width = w; height = h }

        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height)
        format.setByteBuffer("csd-0", ByteBuffer.wrap(toAnnexB(sps)))
        format.setByteBuffer("csd-1", ByteBuffer.wrap(toAnnexB(pps)))
        pendingFormat = format
        pendingMime = MediaFormat.MIMETYPE_VIDEO_AVC
        Log.i(TAG, "Parsed AVC init ${width}x${height} nalLen=$nalLengthSize " +
            "sps=${sps.size} pps=${pps.size}")
        maybeConfigure()
    }

    // HEVCDecoderConfigurationRecord (ISO 14496-15 §8.3.3.1): a fixed 22-byte header, then
    // `numOfArrays` NAL arrays. lengthSizeMinusOne is the low 2 bits of byte 21; VPS/SPS/PPS
    // (NAL types 32/33/34) go together into a single Annex-B csd-0 for the HEVC decoder.
    private fun configureFromHvcc(buf: ByteArray, start: Int) {
        if (started || pendingFormat != null) return
        nalLengthSize = (buf[start + 21].toInt() and 0x03) + 1
        val numArrays = buf[start + 22].toInt() and 0xFF
        var p = start + 23
        val vps = ArrayList<ByteArray>(); val sps = ArrayList<ByteArray>(); val pps = ArrayList<ByteArray>()
        repeat(numArrays) {
            val nalType = buf[p].toInt() and 0x3F; p += 1
            val numNalus = readU16(buf, p); p += 2
            repeat(numNalus) {
                val len = readU16(buf, p); p += 2
                val nal = buf.copyOfRange(p, p + len); p += len
                when (nalType) { 32 -> vps.add(nal); 33 -> sps.add(nal); 34 -> pps.add(nal) }
            }
        }
        if (sps.isEmpty() || pps.isEmpty()) {
            Log.e(TAG, "hvcC missing SPS/PPS (vps=${vps.size} sps=${sps.size} pps=${pps.size})")
            return
        }
        // Dimensions come from the SPS the decoder reads out of csd-0; keep the configured hint
        // and let INFO_OUTPUT_FORMAT_CHANGED correct it (HEVC SPS parsing not reimplemented here).
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_HEVC, width, height)
        format.setByteBuffer("csd-0", ByteBuffer.wrap(toAnnexB(vps + sps + pps)))
        pendingFormat = format
        pendingMime = MediaFormat.MIMETYPE_VIDEO_HEVC
        Log.i(TAG, "Parsed HEVC init ${width}x${height} nalLen=$nalLengthSize " +
            "vps=${vps.size} sps=${sps.size} pps=${pps.size}")
        maybeConfigure()
    }

    // Swap the render surface (SurfaceView recreated on rotation). Called on the main thread.
    @Synchronized
    fun setSurface(s: android.view.Surface?) {
        surface = s
        if (s == null || !s.isValid) return
        if (started) {
            try {
                codec?.setOutputSurface(s)
            } catch (e: Exception) {
                Log.w(TAG, "setOutputSurface failed", e)
            }
        } else {
            maybeConfigure()
        }
    }

    // Create+start the codec once we have BOTH the parsed format and a valid surface. Idempotent.
    @Synchronized
    private fun maybeConfigure() {
        if (started) return
        val fmt = pendingFormat ?: return
        val mime = pendingMime ?: return
        val s = surface
        if (s == null || !s.isValid) {
            Log.i(TAG, "params ready, waiting for a valid surface")
            return
        }
        try {
            val c = MediaCodec.createDecoderByType(mime)
            c.configure(fmt, s, null, 0)
            c.start()
            codec = c
            started = true
            Log.i(TAG, "Decoder configured $mime ${width}x${height} nalLen=$nalLengthSize")
            startRenderLoop()
        } catch (e: Exception) {
            Log.e(TAG, "MediaCodec configure/start failed", e)
        }
    }

    // Scan [start,end) for the 4-byte fourcc [tag]; returns its start index or -1.
    private fun findFourcc(buf: ByteArray, start: Int, end: Int, tag: String): Int {
        val t = tag.toByteArray(Charsets.US_ASCII)
        var i = start
        while (i + 4 <= end) {
            if (buf[i] == t[0] && buf[i + 1] == t[1] && buf[i + 2] == t[2] && buf[i + 3] == t[3]) return i
            i++
        }
        return -1
    }

    // mdat payload = [nalLengthSize-byte BE length + NAL bytes]*  -> one Annex-B access unit.
    // ponytail: assumes mdat holds exactly the NALs for one sample (true for these single-frame
    // fragments). Ceiling: multi-sample fragments would need trun sample-size parsing to split AUs.
    private fun queueAccessUnit(buf: ByteArray, start: Int, end: Int) {
        val out = ByteArrayOutputStream(end - start)
        var p = start
        while (p + nalLengthSize <= end) {
            val len = when (nalLengthSize) {
                4 -> readU32(buf, p).toInt()
                2 -> readU16(buf, p)
                1 -> buf[p].toInt() and 0xFF
                else -> readU32(buf, p).toInt()
            }
            p += nalLengthSize
            if (len <= 0 || p + len > end) break
            out.write(byteArrayOf(0, 0, 0, 1))
            out.write(buf, p, len)
            p += len
        }
        val au = out.toByteArray()
        if (au.isNotEmpty()) pending.add(au)
    }

    private fun startRenderLoop() {
        if (renderThread != null) return
        renderThread = thread(name = "weylus-decode", isDaemon = true) {
            val info = MediaCodec.BufferInfo()
            val c = codec ?: return@thread
            var pts = 0L
            while (running) {
                // Feed inputs.
                val au = pending.poll()
                if (au != null) {
                    val inIdx = c.dequeueInputBuffer(2000)
                    if (inIdx >= 0) {
                        val ib = c.getInputBuffer(inIdx)!!
                        ib.clear()
                        ib.put(au)
                        c.queueInputBuffer(inIdx, 0, au.size, pts, 0)
                        pts += 11111 // ~90fps in us; monotonic timestamps, exact value irrelevant
                        decodedIn++
                    } else {
                        // No input buffer free; requeue and let the drain below make room.
                        pending.add(au)
                    }
                }
                // Drain outputs and present to the surface.
                var outIdx = c.dequeueOutputBuffer(info, 2000)
                while (outIdx >= 0) {
                    c.releaseOutputBuffer(outIdx, true) // render=true -> present
                    rendered++
                    outIdx = c.dequeueOutputBuffer(info, 0)
                }
                if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    val f = c.outputFormat
                    width = f.getInteger(MediaFormat.KEY_WIDTH)
                    height = f.getInteger(MediaFormat.KEY_HEIGHT)
                    Log.i(TAG, "Output format changed -> ${width}x${height}")
                }
                logPerfMaybe()
            }
        }
    }

    private fun logPerfMaybe() {
        val now = System.nanoTime()
        val elapsed = now - lastLogNs
        if (elapsed >= 1_000_000_000L) {
            val r = rendered
            val d = decodedIn
            val fps = ((r - renderedAtLastLog) * 1_000_000_000.0 / elapsed).toInt()
            val inRate = ((d - decodedAtLastLog) * 1_000_000_000.0 / elapsed).toInt()
            Log.i(PERF_TAG, "native_fps=$fps decoded=$inRate res=${width}x${height}")
            renderedAtLastLog = r
            decodedAtLastLog = d
            lastLogNs = now
        }
    }

    fun release() {
        running = false
        renderThread?.join(500)
        try { codec?.stop() } catch (_: Exception) {}
        try { codec?.release() } catch (_: Exception) {}
        codec = null
    }

    // --- box helpers --------------------------------------------------------

    // Recursively find the first child box of [type] within [start,end). Returns its
    // payload [start,end) (i.e. inside the box header). Handles nested container boxes.
    private fun findBox(buf: ByteArray, start: Int, end: Int, type: String): Pair<Int, Int>? {
        var p = start
        while (p + 8 <= end) {
            val size = readU32(buf, p).toInt()
            if (size < 8 || p + size > end) return null
            val t = String(buf, p + 4, 4, Charsets.US_ASCII)
            if (t == type) return Pair(p + 8, p + size)
            // Recurse into known container boxes on the avcC path.
            if (t in CONTAINER_BOXES) {
                findBox(buf, p + 8, p + size, type)?.let { return it }
            } else if (t == "avc1" || t == "avc3") {
                // Sample entries have a fixed 78-byte header before child boxes (incl. avcC).
                findBox(buf, p + 8 + 78, p + size, type)?.let { return it }
            }
            p += size
        }
        return null
    }

    // Parse frame_crop-adjusted width/height from an SPS NAL. Minimal Exp-Golomb reader; enough
    // for the fields we need. Returns null on any parse trouble (we fall back to configured size).
    private fun parseSpsDimensions(sps: ByteArray): Pair<Int, Int>? {
        return try {
            val rbsp = ebspToRbsp(sps)
            val r = BitReader(rbsp)
            r.skipBits(8) // NAL header byte
            val profileIdc = r.readBits(8)
            r.skipBits(8) // constraint flags + reserved
            r.readBits(8) // level_idc
            r.ue() // seq_parameter_set_id
            if (profileIdc in intArrayOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)) {
                val chromaFormat = r.ue()
                if (chromaFormat == 3) r.skipBits(1)
                r.ue() // bit_depth_luma_minus8
                r.ue() // bit_depth_chroma_minus8
                r.skipBits(1) // qpprime_y_zero_transform_bypass_flag
                if (r.readBits(1) == 1) { // seq_scaling_matrix_present_flag
                    val n = if (chromaFormat != 3) 8 else 12
                    for (i in 0 until n) if (r.readBits(1) == 1) skipScalingList(r, if (i < 6) 16 else 64)
                }
            }
            r.ue() // log2_max_frame_num_minus4
            val pocType = r.ue()
            when (pocType) {
                0 -> r.ue()
                1 -> {
                    r.skipBits(1)
                    r.se(); r.se()
                    val n = r.ue()
                    repeat(n) { r.se() }
                }
            }
            r.ue() // max_num_ref_frames
            r.skipBits(1) // gaps_in_frame_num_value_allowed_flag
            val widthMbs = r.ue() + 1
            val heightMapUnits = r.ue() + 1
            val frameMbsOnly = r.readBits(1)
            if (frameMbsOnly == 0) r.skipBits(1) // mb_adaptive_frame_field_flag
            r.skipBits(1) // direct_8x8_inference_flag
            var cropL = 0; var cropR = 0; var cropT = 0; var cropB = 0
            if (r.readBits(1) == 1) { // frame_cropping_flag
                cropL = r.ue(); cropR = r.ue(); cropT = r.ue(); cropB = r.ue()
            }
            val w = widthMbs * 16 - cropL * 2 - cropR * 2
            val h = (2 - frameMbsOnly) * heightMapUnits * 16 - cropT * 2 - cropB * 2
            if (w in 16..8192 && h in 16..8192) Pair(w, h) else null
        } catch (e: Exception) {
            Log.w(TAG, "SPS parse failed, using default dims", e)
            null
        }
    }

    private fun skipScalingList(r: BitReader, size: Int) {
        var last = 8; var next = 8
        for (j in 0 until size) {
            if (next != 0) { val delta = r.se(); next = (last + delta + 256) % 256 }
            last = if (next == 0) last else next
        }
    }

    // Strip emulation-prevention bytes (00 00 03 -> 00 00) so the bit reader sees raw RBSP.
    private fun ebspToRbsp(ebsp: ByteArray): ByteArray {
        val out = ByteArrayOutputStream(ebsp.size)
        var zeros = 0
        var i = 0
        while (i < ebsp.size) {
            val b = ebsp[i].toInt() and 0xFF
            if (zeros >= 2 && b == 0x03 && i + 1 < ebsp.size && (ebsp[i + 1].toInt() and 0xFF) <= 0x03) {
                zeros = 0; i++; continue
            }
            out.write(b)
            zeros = if (b == 0) zeros + 1 else 0
            i++
        }
        return out.toByteArray()
    }
}

// Annex-B: each NAL prefixed with 00 00 00 01.
private fun toAnnexB(nals: List<ByteArray>): ByteArray {
    val out = ByteArrayOutputStream()
    for (n in nals) { out.write(byteArrayOf(0, 0, 0, 1)); out.write(n) }
    return out.toByteArray()
}

private val CONTAINER_BOXES = setOf("moov", "trak", "mdia", "minf", "stbl", "stsd")

private fun readU32(b: ByteArray, o: Int): Long =
    ((b[o].toLong() and 0xFF) shl 24) or ((b[o + 1].toLong() and 0xFF) shl 16) or
        ((b[o + 2].toLong() and 0xFF) shl 8) or (b[o + 3].toLong() and 0xFF)

private fun readU16(b: ByteArray, o: Int): Int =
    ((b[o].toInt() and 0xFF) shl 8) or (b[o + 1].toInt() and 0xFF)

/** Minimal MSB-first bit reader with Exp-Golomb support, for SPS parsing only. */
private class BitReader(private val data: ByteArray) {
    private var bytePos = 0
    private var bitPos = 0

    fun readBits(n: Int): Int {
        var v = 0
        repeat(n) {
            val bit = (data[bytePos].toInt() shr (7 - bitPos)) and 1
            v = (v shl 1) or bit
            bitPos++
            if (bitPos == 8) { bitPos = 0; bytePos++ }
        }
        return v
    }

    fun skipBits(n: Int) { repeat(n) { readBits(1) } }

    fun ue(): Int {
        var zeros = 0
        while (readBits(1) == 0) zeros++
        if (zeros == 0) return 0
        return (1 shl zeros) - 1 + readBits(zeros)
    }

    fun se(): Int {
        val k = ue()
        return if (k % 2 == 0) -(k / 2) else (k + 1) / 2
    }
}
