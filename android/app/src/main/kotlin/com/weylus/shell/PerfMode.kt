package com.weylus.shell

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import android.os.PowerManager
import android.util.Log
import android.view.Display

/**
 * Game-style perf hints, gated on the OS battery saver.
 *
 * Normally the Shell pins sustained performance and the panel's fastest refresh mode, which is
 * the right trade for a plugged-in flagship. On a phone that cannot out-charge its own draw,
 * both are pure cost: the panel and the compositor run at 90/120 Hz for a stream that is capped
 * far below that. When the system power saver is on we drop both hints and let the device pick.
 *
 * Shared by [MainActivity] and [NativeStreamActivity] (they held identical copies of this).
 */
object PerfMode {

    private const val TAG = "WeylusPerf"

    /** Notifies when the OS battery saver flips while the app is in the foreground. */
    fun interface Listener {
        fun onPowerSaveChanged(saving: Boolean)
    }

    fun isPowerSaving(context: Context): Boolean =
        (context.getSystemService(Context.POWER_SERVICE) as? PowerManager)?.isPowerSaveMode ?: false

    /**
     * Apply (or withdraw) the perf hints for the current battery-saver + idle state. Idempotent.
     * Idle uses the same drop-the-pin path as battery saver: nobody has touched the tablet in
     * [IdleWatcher]'s window, so there is no reason to hold the panel at its fastest mode.
     */
    fun apply(activity: Activity, idle: Boolean = false) {
        val saving = isPowerSaving(activity)
        val fastest = !saving && !idle
        try {
            activity.window.setSustainedPerformanceMode(fastest)
        } catch (e: Exception) {
            e.printStackTrace()
        }
        setRefreshRate(activity, fastest = fastest)
        Log.i(
            TAG,
            "power_save=$saving idle=$idle sustained=$fastest " +
                "modeId=${activity.window.attributes.preferredDisplayModeId} " +
                "refresh=${activity.window.attributes.preferredRefreshRate}"
        )
    }

    /**
     * Watch for the saver being toggled from the notification shade. Quick-settings toggles do
     * not resume the activity, so `onResume` alone would leave the hints stale for the whole
     * session. Returns the receiver to unregister in `onDestroy`.
     */
    fun watchPowerSave(activity: Activity, isIdle: () -> Boolean, listener: Listener): BroadcastReceiver {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                apply(activity, isIdle())
                listener.onPowerSaveChanged(isPowerSaving(activity))
            }
        }
        val filter = IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            activity.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            activity.registerReceiver(receiver, filter)
        }
        return receiver
    }

    /** The activity's display, across the API-30 `Activity.getDisplay` split. */
    @Suppress("DEPRECATION")
    fun displayOf(activity: Activity): Display? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) activity.display
        else activity.windowManager.defaultDisplay

    /**
     * Pin the display mode with the current resolution but the highest refresh rate, or clear the
     * pin (`0` = "no preference", the compositor's own choice) when [fastest] is false.
     * preferredDisplayModeId drives the panel more reliably than preferredRefreshRate alone.
     */
    private fun setRefreshRate(activity: Activity, fastest: Boolean) {
        try {
            val attrs = activity.window.attributes
            if (!fastest) {
                attrs.preferredDisplayModeId = 0
                attrs.preferredRefreshRate = 0f
                activity.window.attributes = attrs
                return
            }
            val display = displayOf(activity) ?: return
            val current = display.mode
            val mode = display.supportedModes
                .filter {
                    it.physicalWidth == current.physicalWidth &&
                        it.physicalHeight == current.physicalHeight
                }
                .maxByOrNull { it.refreshRate }
                ?: return
            attrs.preferredDisplayModeId = mode.modeId
            attrs.preferredRefreshRate = mode.refreshRate
            activity.window.attributes = attrs
        } catch (e: Exception) {
            // Some vendors restrict display-mode access; never crash over a perf hint.
            e.printStackTrace()
        }
    }
}
