package com.norfbay.nbcode

import android.Manifest
import android.annotation.SuppressLint
import android.app.AlertDialog
import android.net.Uri
import android.net.http.SslError
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.webkit.CookieManager
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.URLUtil
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import androidx.webkit.ScriptHandler
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import org.json.JSONObject

/** Where the demo is served from. Nothing answers there: the files come out of the app. */
const val DEMO_ORIGIN = "https://demo.localhost"
const val DEMO_START = "$DEMO_ORIGIN/index.html"

/** The web view with NB Code's page, and what the page asks of the device. */
@SuppressLint("SetJavaScriptEnabled")
class Page(private val activity: MainActivity) {
    val web = WebView(activity)
    private val notices = Notices(activity)
    private val script = activity.assets.open("page.js").bufferedReader().use { it.readText() }
    private var placed: ScriptHandler? = null
    private var listensTo: String? = null
    private var toldPermission: String? = null
    private var wanted: String? = null
    private var forgetHistory = false
    private var hasFailed = false

    /** Older than 2021 or so. */
    val isSupported = WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT) &&
        WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)

    fun load(url: String) {
        if (!isSupported) return activity.failed("Update Android System WebView in Google Play, then try again.")
        val origin = HostAddress.originOf(url) ?: return
        if (origin != wanted?.let(HostAddress::originOf)) forgetHistory = true
        wanted = url
        hasFailed = false
        activity.connecting()
        place(origin)
        // Without this an address that is open already would not load anything.
        val now = web.url
        if (now != null && url.substringBefore('#') == now.substringBefore('#') && '#' !in url) web.reload() else web.loadUrl(url)
    }

    fun reload(fallback: String) {
        val here = web.url?.takeIf { HostAddress.originOf(it) == HostAddress.originOf(fallback) }
        load(here ?: wanted?.takeIf { HostAddress.originOf(it) == HostAddress.originOf(fallback) } ?: fallback)
    }

    fun blank() {
        wanted = null
        web.loadUrl("about:blank")
    }

    /**
     * The script and the line back to the app are for the computer that is shown, and for no other page. The page that is
     * loaded keeps the line it has: taking it away under a message crashes the web view.
     */
    fun place(origin: String) {
        val permission = notices.permission(activity)
        if (origin != listensTo) {
            WebViewCompat.removeWebMessageListener(web, BRIDGE)
            WebViewCompat.addWebMessageListener(web, BRIDGE, setOf(origin)) { _, message, source, isMainFrame, reply ->
                if (!isMainFrame || HostAddress.originOf(source.toString()) != activity.shownOrigin) return@addWebMessageListener
                val asked = runCatching { JSONObject(message.data.orEmpty()) }.getOrNull() ?: return@addWebMessageListener
                take(asked) { answer ->
                    reply.postMessage(JSONObject().put("id", asked.optInt("id")).put("reply", answer ?: JSONObject.NULL).toString())
                }
            }
        } else if (permission == toldPermission) {
            return
        }
        listensTo = origin
        toldPermission = permission
        placed?.remove()
        placed = WebViewCompat.addDocumentStartJavaScript(web, script.replace("\"PERMISSION\"", "\"$permission\""), setOf(origin))
    }

    private fun take(asked: JSONObject, answer: (String?) -> Unit) {
        val origin = activity.shownOrigin ?: return
        val message = asked.opt("message")
        when (asked.optString("name")) {
            "nbColour" -> activity.colour(message?.toString().orEmpty())
            "nbApp" -> if (message == "settings") {
                activity.showComputers()
            } else {
                (message as? JSONObject)?.optJSONObject("save")?.let { activity.save(it.optString("name"), it.optString("type"), it.optString("base64")) }
            }
            "nbNotify" -> {
                val notice = message as? JSONObject ?: return
                if (!notice.has("ask")) notices.take(notice, origin)
                else if (!notices.needsAsking()) return answer(notices.permission(activity))
                else return activity.withPermission(Manifest.permission.POST_NOTIFICATIONS) {
                    notices.asked()
                    answer(notices.permission(activity))
                }
            }
        }
        answer(null)
    }

    /**
     * Removes what a computer's page kept here, the key that lets this device in included. Android removes by site,
     * which for a name in a tailnet is every computer of it, so an empty page at the address clears its own storage.
     */
    @SuppressLint("SetJavaScriptEnabled")
    fun forget(origin: String) {
        val empty = WebView(activity)
        empty.settings.javaScriptEnabled = true
        empty.settings.domStorageEnabled = true
        empty.loadDataWithBaseURL(origin, FORGET, "text/html", "utf-8", null)
        // Nothing tells when the script is through; it takes far less than this.
        Handler(Looper.getMainLooper()).postDelayed(empty::destroy, 10_000)
        // Cookies belong to the name, not to the port.
        val cookies = CookieManager.getInstance()
        val secure = if (origin.startsWith("https:")) "; Secure" else ""
        cookies.getCookie(origin)?.split(';')?.forEach { cookies.setCookie(origin, "${it.substringBefore('=').trim()}=; Max-Age=0; Path=/$secure") }
    }

    /** Opens a place in NB Code without loading it anew when it is there. */
    fun open(origin: String, path: String, isThere: Boolean) {
        if (!isThere) return load(origin + path)
        web.evaluateJavascript("window.__nbOpen ? (window.__nbOpen(${JSONObject.quote(path)}), true) : false") {
            if (it != "true") load(origin + path)
        }
    }

    private val client = object : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            val url = request.url
            if (url.scheme?.lowercase() !in listOf("http", "https")) {
                if (url.scheme in listOf("about", "blob", "data")) return false
                if (request.hasGesture()) activity.openOutside(url)
                return true
            }
            // A link leaves NB Code only over it. A sign-in that the page itself goes to comes back by itself.
            if (request.isForMainFrame && request.hasGesture() && !request.isRedirect && HostAddress.originOf(url.toString()) != activity.shownOrigin) {
                activity.openOutside(url)
                return true
            }
            return false
        }

        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
            if (request.url.host != Uri.parse(DEMO_ORIGIN).host) return null
            val path = request.url.path.orEmpty().trimStart('/').ifEmpty { "index.html" }
            val type = TYPES[path.substringAfterLast('.')] ?: "application/octet-stream"
            return runCatching { WebResourceResponse(type, "utf-8", activity.assets.open("demo/$path")) }
                .getOrElse { WebResourceResponse("text/plain", "utf-8", 404, "Not found", emptyMap(), "".byteInputStream()) }
        }

        override fun onPageCommitVisible(view: WebView, url: String) {
            if (!hasFailed && url != "about:blank") activity.ready()
        }

        override fun onPageFinished(view: WebView, url: String) {
            // Back must not lead to the computer that was shown before.
            if (forgetHistory && url != "about:blank") {
                view.clearHistory()
                forgetHistory = false
            }
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            // The web view's own words are codes such as net::ERR_EMPTY_RESPONSE.
            if (request.isForMainFrame) fail("It doesn’t answer.")
        }

        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            // Tailscale answers itself while NB Code isn't running.
            if (request.isForMainFrame && !activity.isReady) fail("NB Code isn’t running there (${response.statusCode}).")
        }

        override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
            handler.cancel()
            if (error.url == wanted) fail("Its certificate can’t be checked.")
        }

        /** Android takes back the memory of pages nobody looks at. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            activity.recreate()
            return true
        }
    }

    private fun fail(problem: String) {
        hasFailed = true
        activity.failed(problem)
    }

    private val chrome = object : WebChromeClient() {
        /** Android asks once for the app. After that only the computer this window shows may listen. */
        override fun onPermissionRequest(request: PermissionRequest) {
            val sound = PermissionRequest.RESOURCE_AUDIO_CAPTURE
            val origin = HostAddress.originOf(request.origin.toString())
            if (origin != activity.shownOrigin || !activity.isListed(origin) || sound !in request.resources) return request.deny()
            activity.withPermission(Manifest.permission.RECORD_AUDIO) { allowed -> if (allowed) request.grant(arrayOf(sound)) else request.deny() }
        }

        override fun onShowFileChooser(view: WebView, chosen: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
            activity.chooseFiles(chosen, params)
            return true
        }

        override fun onCreateWindow(view: WebView, isDialog: Boolean, isUserGesture: Boolean, result: Message): Boolean {
            // A window the page opened empty, to send it somewhere a moment later, or a link for another window.
            val popup = WebView(activity)
            popup.webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                    val url = request.url
                    if (url.scheme in listOf("about", "blob", "data")) return false
                    if (HostAddress.originOf(url.toString()) == activity.shownOrigin) web.loadUrl(url.toString()) else activity.openOutside(url)
                    view.destroy()
                    return true
                }
            }
            (result.obj as WebView.WebViewTransport).webView = popup
            result.sendToTarget()
            return true
        }

        override fun onJsAlert(view: WebView, url: String, message: String, result: JsResult): Boolean {
            AlertDialog.Builder(activity).setMessage(message).setPositiveButton("OK") { _, _ -> result.confirm() }
                .setOnCancelListener { result.cancel() }.show()
            return true
        }

        override fun onJsConfirm(view: WebView, url: String, message: String, result: JsResult): Boolean {
            AlertDialog.Builder(activity).setMessage(message).setPositiveButton("OK") { _, _ -> result.confirm() }
                .setNegativeButton("Cancel") { _, _ -> result.cancel() }.setOnCancelListener { result.cancel() }.show()
            return true
        }

        override fun onJsPrompt(view: WebView, url: String, message: String, initial: String?, result: JsPromptResult): Boolean {
            val field = EditText(activity).apply { setText(initial) }
            AlertDialog.Builder(activity).setMessage(message).setView(field)
                .setPositiveButton("OK") { _, _ -> result.confirm(field.text.toString()) }
                .setNegativeButton("Cancel") { _, _ -> result.cancel() }.setOnCancelListener { result.cancel() }.show()
            return true
        }
    }

    // After the clients it hands to the web view.
    init {
        web.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            mediaPlaybackRequiresUserGesture = false
            // Some links are opened only after the computer has answered, too late to count as a tap.
            javaScriptCanOpenWindowsAutomatically = true
            setSupportMultipleWindows(true)
            allowFileAccess = false
        }
        web.webViewClient = client
        web.webChromeClient = chrome
        web.setDownloadListener { url, _, disposition, type, _ ->
            if (url.startsWith("http")) activity.saveFrom(url, URLUtil.guessFileName(url, disposition, type), type)
        }
    }

    fun destroy() {
        (web.parent as? android.view.ViewGroup)?.removeView(web)
        web.destroy()
    }

    fun layout() = android.widget.FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT)

    private companion object {
        const val BRIDGE = "nbAndroid"
        const val FORGET = """<script>
            localStorage.clear()
            indexedDB.databases().then((all) => all.forEach((one) => indexedDB.deleteDatabase(one.name)))
            window.caches?.keys().then((all) => all.forEach((one) => caches.delete(one)))
            navigator.serviceWorker?.getRegistrations().then((all) => all.forEach((one) => one.unregister()))
        </script>"""
        val TYPES = mapOf(
            "html" to "text/html", "js" to "text/javascript", "mjs" to "text/javascript", "css" to "text/css", "json" to "application/json",
            "svg" to "image/svg+xml", "png" to "image/png", "jpg" to "image/jpeg", "webp" to "image/webp", "ico" to "image/x-icon",
            "woff" to "font/woff", "woff2" to "font/woff2", "wasm" to "application/wasm", "webmanifest" to "application/manifest+json",
        )
    }
}
