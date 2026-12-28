package com.norfbay.nbcode

import android.app.Activity
import android.app.Dialog
import android.app.KeyguardManager
import android.content.Context
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.os.SystemClock
import android.view.Gravity
import android.view.KeyEvent
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.WindowManager

/** Asks for the fingerprint, the face or the device's code before NB Code is shown, when the person wants that. */
object Lock {
    private var isLocked: Boolean? = null
    private var isAsking = false
    private var choosingSince: Long? = null

    private fun kept(context: Context) = context.getSharedPreferences("app", Context.MODE_PRIVATE)
    fun isOn(context: Context) = kept(context).getBoolean("lock", false)
    fun isLocked(context: Context) = isLocked ?: isOn(context).also { isLocked = it }
    fun canAsk(context: Context) = context.getSystemService(KeyguardManager::class.java).isDeviceSecure

    /** The app is out of sight. Its own question doesn't count. */
    fun left(context: Context, isChoosing: Boolean) {
        if (!isOn(context) || isAsking) return
        if (isChoosing) choosingSince = SystemClock.elapsedRealtime() else isLocked = true
    }

    /**
     * The app is in sight again. A file or photo chooser hides it too, and doesn't tell whether the person stayed with it.
     * Picking takes a moment; after longer than that somebody else may be holding the device.
     */
    fun back() {
        if (choosingSince?.let { SystemClock.elapsedRealtime() - it > 30_000 } == true) isLocked = true
        choosingSince = null
    }

    fun set(activity: Activity, on: Boolean, done: () -> Unit) {
        ask(activity, if (on) "Lock NB Code" else "Stop locking NB Code") {
            kept(activity).edit().putBoolean("lock", on).apply()
            isLocked = false
            done()
        }
    }

    fun unlock(activity: Activity, done: () -> Unit) {
        // Without a screen lock there is nothing to ask for, and nothing the lock could keep out.
        if (!canAsk(activity)) {
            kept(activity).edit().putBoolean("lock", false).apply()
            isLocked = false
            return done()
        }
        ask(activity, "Open NB Code") {
            isLocked = false
            done()
        }
    }

    private fun ask(activity: Activity, why: String, yes: () -> Unit) {
        if (isAsking) return
        isAsking = true
        val prompt = BiometricPrompt.Builder(activity).setTitle(why)
        if (Build.VERSION.SDK_INT >= 30) {
            prompt.setAllowedAuthenticators(Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL)
        } else {
            @Suppress("DEPRECATION")
            prompt.setDeviceCredentialAllowed(true)
        }
        prompt.build().authenticate(CancellationSignal(), activity.mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                isAsking = false
                yes()
            }

            override fun onAuthenticationError(code: Int, message: CharSequence) {
                isAsking = false
            }
        })
    }

    /** Covers everything while locked. A window of its own also covers sheets and questions that are open. */
    fun cover(activity: Activity, unlock: () -> Unit): Dialog {
        val cover = Dialog(activity, R.style.Theme_NBCode)
        val content = activity.column(
            activity.title("NB Code is locked"),
            activity.button("Unlock", unlock),
        )
        content.gravity = Gravity.CENTER
        cover.setContentView(content)
        cover.window?.setLayout(MATCH_PARENT, MATCH_PARENT)
        cover.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        cover.setCancelable(false)
        // Back leaves the app, as it would from the first page.
        cover.setOnKeyListener { _, key, event ->
            if (key == KeyEvent.KEYCODE_BACK && event.action == KeyEvent.ACTION_UP) activity.moveTaskToBack(true)
            key == KeyEvent.KEYCODE_BACK
        }
        cover.show()
        return cover
    }
}
