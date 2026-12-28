package com.norfbay.nbcode

import android.content.Context
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

fun Context.hostStore(): HostStore {
    val kept = getSharedPreferences("computers", Context.MODE_PRIVATE)
    return HostStore({ kept.getString("hosts", null) }, { kept.edit().putString("hosts", it).apply() })
}

/** Whether NB Code answers at an address. */
data class Health(val isGood: Boolean, val text: String) {
    companion object {
        private val elsewhere = Health(false, "NB Code isn’t running there")

        suspend fun check(origin: String): Health = withContext(Dispatchers.IO) {
            try {
                val connection = URL("$origin/api/health").openConnection() as HttpURLConnection
                connection.connectTimeout = 6000
                connection.readTimeout = 6000
                connection.useCaches = false
                if (connection.responseCode != 200) return@withContext elsewhere
                val answer = runCatching { JSONObject(connection.inputStream.bufferedReader().readText()) }.getOrNull()
                if (answer?.optString("name")?.startsWith("NB Code") != true) return@withContext elsewhere
                Health(true, "NB Code ${answer.optString("version")}")
            } catch (e: Exception) {
                // Java's words for this are class names and addresses.
                Health(false, "It doesn’t answer")
            }
        }
    }
}

/** 100.64.0.0/10 */
fun isTailscaleAddress(text: String): Boolean {
    val parts = text.split('.').mapNotNull { it.toIntOrNull() }
    return parts.size == 4 && parts[0] == 100 && parts[1] in 64..127
}

/** Whether this device is in a tailnet now: one of its tunnels has an address from Tailscale's range. */
fun hasTailscale(): Boolean = runCatching {
    NetworkInterface.getNetworkInterfaces().asSequence().any { tunnel ->
        tunnel.isUp && tunnel.name.startsWith("tun") &&
            tunnel.inetAddresses.asSequence().any { it is Inet4Address && isTailscaleAddress(it.hostAddress ?: "") }
    }
}.getOrDefault(false)
