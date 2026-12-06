package com.weylus.shell

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.TextView

class MainActivity : Activity() {

    private lateinit var webView: WebView
    private var powerSaveReceiver: android.content.BroadcastReceiver? = null
    private var connectingOverlay: View? = null
    private var connectingStatus: TextView? = null
    private var currentUrl: String = ""
    private val handler = Handler(Looper.getMainLooper())
    private var reloadDelayMs = 500L
    private val maxReloadDelayMs = 5000L
    private var isInitialPageLoaded = false
    private val idleWatcher = IdleWatcher { idle -> PerfMode.apply(this, idle) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        setupWebView()

        val root = FrameLayout(this)
        root.addView(
            webView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        )
        val overlay = layoutInflater.inflate(R.layout.connecting_overlay, root, false)
        root.addView(overlay)
        connectingOverlay = overlay
        connectingStatus = overlay.findViewById(R.id.connecting_status)
        setContentView(root)

        setupWindowFlags()
        PerfMode.apply(this)
        idleWatcher.start()
        // Battery saver is toggled from the shade, which never resumes us — watch the broadcast
        // and push the new state into the web client so the stream drops too, not just the panel.
        powerSaveReceiver = PerfMode.watchPowerSave(this, { idleWatcher.isIdle }) { saving -> pushBatterySaver(saving) }

        val targetUrl = resolveTargetUrl(intent)
        if (!targetUrl.isNullOrEmpty()) {
            loadUrl(targetUrl)
        } else {
            hideConnecting()
            showAddressInputDialog("192.168.1.100:1701")
        }
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        setIntent(intent)
        val url = resolveTargetUrl(intent)
        if (!url.isNullOrEmpty()) {
            loadUrl(url)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // Immersive bars can reappear after the soft keyboard / a transient swipe; re-hide them.
        if (hasFocus) hideSystemBars()
    }

    override fun onResume() {
        super.onResume()
        // Re-assert the hints so they survive config changes / display topology changes.
        PerfMode.apply(this)
        // Bringing the app back counts as interaction: restart the idle countdown from the pinned state.
        idleWatcher.touch()
    }

    override fun onDestroy() {
        super.onDestroy()
        idleWatcher.stop()
        powerSaveReceiver?.let { runCatching { unregisterReceiver(it) } }
        powerSaveReceiver = null
    }

    override fun onUserInteraction() {
        super.onUserInteraction()
        idleWatcher.touch()
    }

    /**
     * Tell the web client to enter/leave Battery Saver (half resolution, 30 fps cap). The hook is
     * defined in ts/lib.ts; a page that has not finished loading simply has no function yet, and
     * [onPageFinished] re-pushes the current state.
     */
    private fun pushBatterySaver(saving: Boolean) {
        webView.evaluateJavascript("window.weylus_set_battery_saver?.($saving)", null)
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
                // Catch any vendor-specific PhoneWindow getInsetsController NullPointerExceptions
                e.printStackTrace()
            }
        }
    }

    private fun setupWebView() {
        webView = WebView(this).apply {
            // Dark canvas so the WebView never flashes white before the stream paints.
            setBackgroundColor(resources.getColor(R.color.bg_canvas, theme))
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.mediaPlaybackRequiresUserGesture = false
            settings.cacheMode = WebSettings.LOAD_NO_CACHE

            isLongClickable = false
            setOnLongClickListener { true }

            webViewClient = object : WebViewClient() {
                override fun onPageFinished(view: WebView?, url: String?) {
                    super.onPageFinished(view, url)
                    isInitialPageLoaded = true
                    reloadDelayMs = 500L
                    hideConnecting()
                    pushBatterySaver(PerfMode.isPowerSaving(this@MainActivity))
                }

                override fun onReceivedError(
                    view: WebView?,
                    request: WebResourceRequest?,
                    error: WebResourceError?
                ) {
                    super.onReceivedError(view, request, error)
                    if (request?.isForMainFrame == true && !isInitialPageLoaded) {
                        showConnecting("Waiting for host…")
                        scheduleReload()
                    }
                }
            }
        }
        WebView.setWebContentsDebuggingEnabled(true)
    }

    private fun showConnecting(status: String) {
        connectingStatus?.text = status
        connectingOverlay?.visibility = View.VISIBLE
    }

    private fun hideConnecting() {
        connectingOverlay?.visibility = View.GONE
    }

    private fun scheduleReload() {
        handler.removeCallbacksAndMessages(null)
        handler.postDelayed({
            if (!isDestroyed && !isFinishing && currentUrl.isNotEmpty()) {
                webView.loadUrl(currentUrl)
                reloadDelayMs = (reloadDelayMs * 2).coerceAtMost(maxReloadDelayMs)
            }
        }, reloadDelayMs)
    }

    private fun resolveTargetUrl(intent: Intent?): String? {
        val extraUrl = intent?.getStringExtra("url")
        if (!extraUrl.isNullOrEmpty()) {
            return formatUrl(extraUrl)
        }
        val dataUrl = intent?.dataString
        if (!dataUrl.isNullOrEmpty()) {
            return formatUrl(dataUrl)
        }
        val prefs = getSharedPreferences("weylus_shell_prefs", Context.MODE_PRIVATE)
        val saved = prefs.getString("last_url", null)
        if (!saved.isNullOrEmpty()) {
            return formatUrl(saved)
        }
        return null
    }

    private fun formatUrl(input: String): String {
        val trimmed = input.trim()
        return if (!trimmed.startsWith("http://") && !trimmed.startsWith("https://")) {
            "http://$trimmed"
        } else {
            trimmed
        }
    }

    private fun loadUrl(url: String) {
        currentUrl = url
        isInitialPageLoaded = false
        showConnecting("Connecting…")
        val prefs = getSharedPreferences("weylus_shell_prefs", Context.MODE_PRIVATE)
        prefs.edit().putString("last_url", url).apply()
        webView.loadUrl(url)
    }

    private fun hostPortOf(url: String): String =
        url.removePrefix("http://").removePrefix("https://")

    private fun showAddressInputDialog(defaultAddress: String) {
        val view = layoutInflater.inflate(R.layout.dialog_address, null)
        val input = view.findViewById<EditText>(R.id.address_input).apply {
            setText(if (currentUrl.isNotEmpty()) hostPortOf(currentUrl) else defaultAddress)
            selectAll()
        }

        val dialog = AlertDialog.Builder(this, R.style.AppDialog)
            .setView(view)
            .setPositiveButton("Connect") { _, _ ->
                val raw = input.text.toString()
                if (raw.isNotBlank()) loadUrl(formatUrl(raw))
            }
            .setNegativeButton("Cancel") { d, _ -> d.dismiss() }
            .setCancelable(true)
            .create()

        // Enter/Go on the keyboard connects, same as the button.
        input.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_GO) {
                val raw = input.text.toString()
                if (raw.isNotBlank()) {
                    dialog.dismiss()
                    loadUrl(formatUrl(raw))
                }
                true
            } else false
        }
        dialog.show()
    }

    private fun showMenuDialog() {
        val options = arrayOf("Reconnect", "Change address", "Exit")
        AlertDialog.Builder(this, R.style.AppDialog)
            .setTitle("Weylus")
            .setItems(options) { _, which ->
                when (which) {
                    0 -> if (currentUrl.isNotEmpty()) loadUrl(currentUrl)
                         else showAddressInputDialog("192.168.1.100:1701")
                    1 -> showAddressInputDialog(
                        if (currentUrl.isNotEmpty()) hostPortOf(currentUrl) else "192.168.1.100:1701"
                    )
                    2 -> finish()
                }
            }
            .show()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            if (::webView.isInitialized && webView.canGoBack()) {
                webView.goBack()
                return true
            } else {
                showMenuDialog()
                return true
            }
        }
        return super.onKeyDown(keyCode, event)
    }
}
