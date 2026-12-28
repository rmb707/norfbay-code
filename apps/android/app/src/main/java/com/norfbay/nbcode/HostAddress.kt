package com.norfbay.nbcode

import java.net.URI
import java.net.URLDecoder

/**
 * An address of NB Code, from a code, a link or what somebody typed. The same rules as `HostAddress.swift` of the app for
 * iPhone and iPad; their tests check the same cases.
 *
 * [origin] is `https://mac.tail1234.ts.net:7337`, without anything after it, and is what a computer is known by. [open] is
 * what to open the first time: the code from the computer has a key for one use after the `#`.
 */
data class HostAddress(val origin: String, val open: String) {
    companion object {
        private const val PORT = 7337

        fun of(typed: String): HostAddress? {
            var text = typed.trim()
            if (text.startsWith("nbcode:", ignoreCase = true)) text = inLink(text) ?: return null
            if (text.isEmpty() || text.any { it.isWhitespace() }) return null
            val hasScheme = "://" in text
            val parts = parse(if (hasScheme) text else "http://$text") ?: return null
            var scheme = parts.scheme?.lowercase() ?: return null
            val host = parts.host?.lowercase()?.takeIf { it.isNotEmpty() } ?: return null
            if (scheme !in listOf("http", "https") || parts.rawUserInfo != null) return null
            var port = parts.port
            if (hasScheme && scheme == "http" && !isOnOwnNetwork(host)) return null
            if (!hasScheme) {
                val isOwnNetwork = isOnOwnNetwork(host)
                scheme = if (host.endsWith(".ts.net") || !isOwnNetwork) "https" else "http"
                if (port == -1 && isOwnNetwork) port = PORT
            }
            val open = buildString {
                append(scheme).append("://").append(host)
                if (port != -1) append(':').append(port)
                append(parts.rawPath.ifEmpty { "/" })
                parts.rawQuery?.let { append('?').append(it) }
                parts.rawFragment?.let { append('#').append(it) }
            }
            return HostAddress(origin(scheme, host, port), open)
        }

        /** The same text for the same server, however it was written. */
        fun originOf(url: String): String? {
            val parts = parse(url) ?: return null
            val scheme = parts.scheme?.lowercase() ?: return null
            val host = parts.host?.lowercase() ?: return null
            return origin(scheme, host, parts.port)
        }

        private fun origin(scheme: String, host: String, port: Int): String {
            val isStandard = port == -1 || (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
            val bare = host.trim('[', ']')
            return "$scheme://${if (':' in bare) "[$bare]" else bare}${if (isStandard) "" else ":$port"}"
        }

        private fun parse(text: String): URI? = runCatching { URI(text).parseServerAuthority() }.getOrNull()

        /** `nbcode://connect?url=…` */
        private fun inLink(text: String): String? {
            val link = runCatching { URI(text) }.getOrNull() ?: return null
            if (link.host?.lowercase() != "connect") return null
            val value = link.rawQuery?.split('&')?.firstOrNull { it.startsWith("url=") }?.substringAfter('=') ?: return null
            val url = runCatching { URLDecoder.decode(value.replace("+", "%2B"), "UTF-8") }.getOrNull() ?: return null
            if (url.startsWith("nbcode:", ignoreCase = true)) return null
            // Somebody who didn't escape the inner address left its last part on the outer one.
            val rest = link.rawFragment
            return if (rest == null || '#' in url) url else "$url#$rest"
        }

        /**
         * Names and addresses that only mean something in a home, an office or a tailnet. Plain http goes nowhere else:
         * on the way there it could be read and changed. Android's own rules can't say this about ranges of numbers.
         */
        private fun isOnOwnNetwork(host: String): Boolean {
            val bare = host.trim('[', ']')
            if (':' in bare) return bare == "::1" || Regex("""^(f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):.*""").matches(bare)
            if (listOf(".ts.net", ".local", ".lan", ".home.arpa", ".internal").any { bare.endsWith(it) }) return true
            // A name without a dot is one of this network, unless it is a number written another way.
            if ('.' !in bare) return bare.any { it.isLetter() } && !bare.startsWith("0x")
            // To a web view a number that begins with 0 is in base eight, so only the plain way of writing counts.
            val numbers = bare.split('.').map { part -> part.toIntOrNull()?.takeIf { it in 0..255 && "$it" == part } ?: return false }
            if (numbers.size != 4) return false
            val (first, second) = numbers
            return first == 10 || first == 127 || first == 192 && second == 168 || first == 172 && second in 16..31 ||
                first == 169 && second == 254 || first == 100 && second in 64..127
        }
    }
}
