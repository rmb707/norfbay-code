package com.norfbay.nbcode

import android.Manifest
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import org.json.JSONArray
import org.json.JSONObject

/** Shows the page's notices as notices of the device, and leads back to the thread when one is tapped. */
class Notices(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val kept = context.getSharedPreferences("app", Context.MODE_PRIVATE)

    init {
        manager.createNotificationChannel(NotificationChannel("notices", "Notices", NotificationManager.IMPORTANCE_HIGH))
        // For a notice the page asks to be silent, or makes its own sound for.
        manager.createNotificationChannel(NotificationChannel("quiet", "Quiet notices", NotificationManager.IMPORTANCE_LOW))
    }

    /** In the page's words. */
    fun permission(activity: Activity): String = when {
        manager.areNotificationsEnabled() -> "granted"
        !needsAsking() -> "denied"
        // Android forgets that it asked only when the person can be asked again.
        kept.getBoolean(ASKED, false) && !activity.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS) -> "denied"
        else -> "default"
    }

    fun needsAsking() = Build.VERSION.SDK_INT >= 33 &&
        context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED

    fun asked() = kept.edit().putBoolean(ASKED, true).apply()

    /** What the page sends: one to show, those that are over, or those that are still open. */
    fun take(message: JSONObject, origin: String) {
        message.optJSONObject("show")?.let { show(it, origin) }
        message.optJSONArray("close")?.let { closed -> texts(closed).forEach { manager.cancel(id(it, origin), 0) } }
        message.optJSONArray("open")?.let { open ->
            val still = texts(open).map { id(it, origin) }.toSet()
            manager.activeNotifications.mapNotNull { it.tag }
                .filter { it.startsWith("$origin ") && it !in still }
                .forEach { manager.cancel(it, 0) }
        }
    }

    private fun show(notice: JSONObject, origin: String) {
        if (!manager.areNotificationsEnabled()) return
        val tag = id(notice.optString("tag"), origin)
        val open = Intent(context, MainActivity::class.java)
            .setAction(Intent.ACTION_VIEW)
            // Makes each notice's intent its own.
            .setData(Uri.fromParts("nbnotice", tag, null))
            .putExtra(MainActivity.ORIGIN, origin)
            .putExtra(MainActivity.PATH, notice.optString("path"))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val built = NotificationCompat.Builder(context, if (notice.optBoolean("silent")) "quiet" else "notices")
            .setSmallIcon(R.drawable.ic_notice)
            .setContentTitle(notice.optString("title", "NB Code"))
            .setContentText(notice.optString("body"))
            .setStyle(NotificationCompat.BigTextStyle().bigText(notice.optString("body")))
            .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
            .setAutoCancel(true)
            // Titles are names of threads and projects.
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .build()
        manager.notify(tag, 0, built)
    }

    private fun texts(list: JSONArray) = (0 until list.length()).map { list.getString(it) }
    private fun id(tag: String, origin: String) = "$origin $tag"

    private companion object {
        const val ASKED = "askedForNotices"
    }
}
