package com.norfbay.nbcode

import org.json.JSONArray
import org.json.JSONObject
import java.net.URI

data class Host(val origin: String, val name: String, val usedAt: Long) {
    /** The address without what is the same for all. */
    val shortAddress get() = origin.removePrefix("https://")
}

/** The computers this device knows, the one used last first. [read] and [write] keep them. */
class HostStore(private val read: () -> String?, private val write: (String) -> Unit) {
    var hosts: List<Host> = load()
        private set

    fun host(origin: String) = hosts.firstOrNull { it.origin == origin }

    /** Adds a computer, or brings the one that is there to the top. */
    fun use(origin: String, now: Long = System.currentTimeMillis()): Host {
        val host = (host(origin) ?: Host(origin, nameFor(origin), now)).copy(usedAt = now)
        hosts = listOf(host) + hosts.filter { it.origin != origin }
        save()
        return host
    }

    fun change(host: Host, name: String, address: HostAddress) {
        val at = hosts.indexOfFirst { it.origin == host.origin }
        if (at < 0) return
        val changed = Host(address.origin, name.trim().ifEmpty { nameFor(address.origin) }, host.usedAt)
        // It may be the address of one that is there already.
        hosts = hosts.mapIndexed { i, old -> if (i == at) changed else old }.filterIndexed { i, old -> i == at || old.origin != address.origin }
        save()
    }

    fun remove(host: Host) {
        hosts = hosts.filter { it.origin != host.origin }
        save()
    }

    private fun load(): List<Host> = runCatching {
        val list = JSONArray(read() ?: "[]")
        (0 until list.length())
            .map { list.getJSONObject(it) }
            .map { Host(it.getString("origin"), it.getString("name"), it.getLong("usedAt")) }
            .filter { HostAddress.of(it.origin) != null }
    }.getOrDefault(emptyList())

    private fun save() = write(
        JSONArray(hosts.map { JSONObject().put("origin", it.origin).put("name", it.name).put("usedAt", it.usedAt) }).toString(),
    )

    companion object {
        /** `studio-mac.tail1234.ts.net` becomes `Studio Mac`. An address in numbers stays as it is. */
        fun nameFor(origin: String): String {
            val host = runCatching { URI(origin).host }.getOrNull()?.trim('[', ']') ?: return origin
            if (':' in host || host.all { it.isDigit() || it == '.' }) return host
            return host.substringBefore('.').split('-').joinToString(" ") { word -> word.replaceFirstChar { it.uppercase() } }
        }
    }
}
