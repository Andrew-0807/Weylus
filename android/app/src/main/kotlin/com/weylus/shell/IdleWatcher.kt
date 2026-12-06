package com.weylus.shell

import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/**
 * Flips idle after [timeoutMs] with no [touch] call. Feed it from
 * `Activity.onUserInteraction()` — Android already calls that on every dispatched touch/key
 * event, so no new touch plumbing is needed.
 *
 * Checked on a fixed poll instead of a single postDelayed-per-touch: touches arrive in bursts
 * (a drag is hundreds of MotionEvents), and rescheduling a Handler callback per event is wasted
 * work for a 15s-granularity signal.
 */
class IdleWatcher(
    private val timeoutMs: Long = 15_000,
    private val pollMs: Long = 5_000,
    private val onIdleChanged: (Boolean) -> Unit,
) {
    private val handler = Handler(Looper.getMainLooper())
    private var lastInteraction = SystemClock.elapsedRealtime()
    private var idle = false
    val isIdle: Boolean get() = idle

    private val poll = object : Runnable {
        override fun run() {
            val nowIdle = SystemClock.elapsedRealtime() - lastInteraction >= timeoutMs
            if (nowIdle != idle) {
                idle = nowIdle
                onIdleChanged(idle)
            }
            handler.postDelayed(this, pollMs)
        }
    }

    fun start() {
        handler.postDelayed(poll, pollMs)
    }

    fun stop() {
        handler.removeCallbacks(poll)
    }

    /** Call from `onUserInteraction()`. */
    fun touch() {
        lastInteraction = SystemClock.elapsedRealtime()
        if (idle) {
            idle = false
            onIdleChanged(false)
        }
    }
}
