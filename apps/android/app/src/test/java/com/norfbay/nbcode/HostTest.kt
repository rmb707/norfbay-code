package com.norfbay.nbcode

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/** The same cases as `apps/ios/tests/main.swift`. */
class HostTest {
    private val code = "0123456789abcdef0123456789abcdef"
    private val studio = "https://mac.tail1234.ts.net:7337"

    @Test
    fun `what is typed, pasted, scanned or linked, and which computer it means`() {
        val cases = listOf(
            studio to studio,
            "  $studio/ \n" to studio,
            "HTTPS://Mac.Tail1234.ts.net:7337/?thread=thr_1" to studio,
            "mac.tail1234.ts.net" to studio,
            "mac.tail1234.ts.net:8443" to "https://mac.tail1234.ts.net:8443",
            "https://mac.tail1234.ts.net:443/" to "https://mac.tail1234.ts.net",
            "192.168.1.20" to "http://192.168.1.20:7337",
            "studio.local:7400" to "http://studio.local:7400",
            "localhost:7401" to "http://localhost:7401",
            "http://[::1]:7337/" to "http://[::1]:7337",
            "code.example.com" to "https://code.example.com",
            "nbcode://connect?url=https%3A%2F%2Fmac.tail1234.ts.net%3A7337" to studio,
            "nbcode://connect?url=$studio" to studio,
            "" to null,
            "not an address" to null,
            "javascript:alert(1)" to null,
            "file:///etc/passwd" to null,
            "ftp://mac.tail1234.ts.net" to null,
            "https://" to null,
            "https://user:pass@mac.tail1234.ts.net" to null,
            "nbcode://connect" to null,
            "nbcode://other?url=$studio" to null,
            "nbcode://connect?url=nbcode://connect?url=$studio" to null,
            "nbcode://connect?url=javascript:alert(1)" to null,
            "WIFI:S:home;T:WPA;P:secret;;" to null,
            // Plain http only goes where nobody outside this network or the tailnet is on the way.
            "http://10.0.0.3:7337" to "http://10.0.0.3:7337",
            "http://172.${31}.0.9" to "http://172.${31}.0.9",
            "http://169.254.7.7" to "http://169.254.7.7",
            "http://100.100.100.200:7337" to "http://100.100.100.200:7337",
            "http://127.0.0.1:7337" to "http://127.0.0.1:7337",
            "http://studio:7337" to "http://studio:7337",
            "http://mac.tail1234.ts.net:7337" to "http://mac.tail1234.ts.net:7337",
            "http://[fd7a:115c:a1e0::1]:7337" to "http://[fd7a:115c:a1e0::1]:7337",
            "http://[fe80::1]" to "http://[fe80::1]",
            "http://code.example.com" to null,
            "http://8.8.8.8:7337" to null,
            "http://172.32.0.1" to null,
            "http://100.128.0.1" to null,
            "http://010.0.0.1" to null,
            "http://134744072" to null,
            "http://0x08080808" to null,
            "http://192.168.1.1.example.com" to null,
            "http://[2001:db8::1]" to null,
            "nbcode://connect?url=http%3A%2F%2Fcode.example.com" to null,
            "8.8.8.8" to "https://8.8.8.8",
            "http://mac.lan:7337" to "http://mac.lan:7337",
            "http://nas.home.arpa" to "http://nas.home.arpa",
            "build.internal" to "http://build.internal:7337",
            "http://lan.example.com" to null,
            "http://a%20b" to null,
        )
        for ((text, want) in cases) assertEquals(text, want, HostAddress.of(text)?.origin)
    }

    @Test
    fun `the key for one use gets to the page`() {
        val scanned = HostAddress.of("$studio/?settings=phone#allow=$code")!!
        assertEquals("$studio/?settings=phone#allow=$code", scanned.open)
        assertEquals(studio, scanned.origin)
        val escaped = java.net.URLEncoder.encode("$studio/?settings=phone#allow=$code", "UTF-8")
        assertEquals(scanned.open, HostAddress.of("nbcode://connect?url=$escaped")?.open)
        assertEquals(scanned.open, HostAddress.of("nbcode://connect?url=$studio/?settings=phone#allow=$code")?.open)
    }

    @Test
    fun `the list of computers`() {
        var kept: String? = null
        fun store() = HostStore({ kept }, { kept = it })
        val list = store()
        assertEquals(emptyList<Host>(), list.hosts)
        list.use(studio, 1)
        list.use("http://192.168.1.20:7337", 2)
        assertEquals(listOf("192.168.1.20", "Mac"), list.hosts.map { it.name })
        list.use(studio, 3)
        assertEquals(listOf(studio, "http://192.168.1.20:7337"), list.hosts.map { it.origin })
        list.change(list.host(studio)!!, " Desk ", HostAddress.of(studio)!!)
        assertEquals("after a restart", list.hosts, store().hosts)
        assertEquals("Desk", list.host(studio)?.name)
        assertFalse("keeps no key", kept!!.contains(code))
        list.change(list.host(studio)!!, "Desk", HostAddress.of("192.168.1.20")!!)
        assertEquals(listOf("Desk"), list.hosts.map { it.name })
        list.remove(list.hosts.first())
        assertEquals(emptyList<Host>(), store().hosts)
        // Saved by an earlier version, which let plain http go anywhere. It is left out, not opened.
        kept = """[{"origin":"http://code.example.com","name":"Old","usedAt":2},{"origin":"$studio","name":"Desk","usedAt":1}]"""
        assertEquals(listOf(studio), store().hosts.map { it.origin })
        kept = "damaged"
        assertEquals(emptyList<Host>(), store().hosts)
        assertEquals("Studio Mac", HostStore.nameFor("https://studio-mac.tail1234.ts.net:7337"))
    }

    @Test
    fun `addresses of Tailscale`() {
        assertEquals(
            listOf(true, true, false, false, false, false),
            listOf("100.64.0.1", "100.100.100.200", "100.128.0.1", "100.63.0.1", "10.0.0.1", "100.64").map(::isTailscaleAddress),
        )
    }
}

class ScanTest {
    @Test
    fun `a code in a camera picture whose rows are longer than it is wide`() {
        val text = "https://mac.tail1234.ts.net:7337/?settings=phone#allow=0123456789abcdef0123456789abcdef"
        val code = com.google.zxing.qrcode.QRCodeWriter().encode(text, com.google.zxing.BarcodeFormat.QR_CODE, 300, 300)
        val stride = 320
        val luma = ByteArray(stride * 300) { at -> if (at % stride < 300 && code[at % stride, at / stride]) 0 else 255.toByte() }
        assertEquals(text, readQr(luma, stride, 300, 300))
        assertEquals(null, readQr(ByteArray(stride * 300) { 255.toByte() }, stride, 300, 300))
    }
}
