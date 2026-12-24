package za.posmos.sdk

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.view.WindowManager

/** Keeps the screen awake while the scanner is visible. */
object ScreenWake {
    fun shouldTakeOver(alreadyKeepingAwake: Boolean): Boolean = !alreadyKeepingAwake

    fun findActivity(context: Context): Activity? {
        var current = context
        while (current is ContextWrapper) {
            if (current is Activity) return current
            current = current.baseContext
        }
        return null
    }

    /** A later begin that finds the flag already set must not forget that we set it. */
    fun rememberChange(alreadyChanged: Boolean, began: Boolean): Boolean = alreadyChanged || began

    fun begin(activity: Activity): Boolean {
        val flags = activity.window.attributes.flags
        val already = flags and WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON != 0
        if (shouldTakeOver(already)) {
            activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            return true
        }
        return false
    }

    fun end(activity: Activity, changed: Boolean) {
        if (changed) {
            activity.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }
}
