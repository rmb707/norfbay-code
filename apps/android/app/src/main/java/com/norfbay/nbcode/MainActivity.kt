package com.norfbay.nbcode

import android.Manifest
import android.annotation.SuppressLint
import android.app.AlertDialog
import android.content.ActivityNotFoundException
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.MediaStore
import android.util.Base64
import android.view.Gravity
import android.view.KeyEvent
import android.view.KeyboardShortcutGroup
import android.view.KeyboardShortcutInfo
import android.view.Menu
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.webkit.CookieManager
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.FileProvider
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID
import kotlin.concurrent.thread
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** One window: the computer it shows, the page, and what is around the page. */
class MainActivity : ComponentActivity() {
    enum class Phase { CONNECTING, READY, FAILED }

    var host: Host? = null
        private set
    var isDemo = false
        private set
    var phase = Phase.CONNECTING
        private set
    var problem = ""
        private set
    val isReady get() = phase == Phase.READY
    val shownOrigin get() = if (isDemo) DEMO_ORIGIN else host?.origin

    /** A file or photo chooser is open, which hides the app for a moment. */
    var isChoosing = false
        private set

    private lateinit var page: Page
    private lateinit var root: LinearLayout
    private lateinit var over: FrameLayout
    private lateinit var demoBar: LinearLayout
    private lateinit var sharedBar: LinearLayout
    private var isShowingComputers = false
    private var screen = ""
    private var pageColour = Color.parseColor("#09090c")
    private var sharedProblem = ""
    private var cover: android.app.Dialog? = null
    private var hasAsked = false
    private var night = 0

    private var chosen: ValueCallback<Array<Uri>>? = null
    private var photo: Uri? = null
    private var permitted: ((Boolean) -> Unit)? = null

    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        isChoosing = false
        permitted?.also { permitted = null }?.invoke(allowed)
    }
    private val files = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val data = result.data
        val many = data?.clipData?.let { clip -> (0 until clip.itemCount).map { clip.getItemAt(it).uri } }
        give(if (result.resultCode == RESULT_OK) many ?: listOfNotNull(data?.data) else emptyList())
    }
    private val camera = registerForActivityResult(ActivityResultContracts.TakePicture()) { taken ->
        give(listOfNotNull(photo.takeIf { taken }))
    }
    private val scanner = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val address = result.data?.getStringExtra(ScannerActivity.TEXT)?.let(HostAddress::of) ?: return@registerForActivityResult
        // Anybody can print a code, so one for a computer that isn't known asks like a link does.
        if (isListed(address.origin)) connect(address) else propose(address)
    }

    private val back = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
            if (isShowingComputers) return showComputers(false)
            if (screen.isEmpty() && page.web.canGoBack()) return page.web.goBack()
            isEnabled = false
            onBackPressedDispatcher.onBackPressed()
            isEnabled = true
        }
    }

    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            runOnUiThread { if (phase == Phase.FAILED && host != null) reload() }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        pageColour = getSharedPreferences("app", MODE_PRIVATE).getInt("background", pageColour)
        page = Page(this)
        night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        build()
        onBackPressedDispatcher.addCallback(this, back)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)

        val kept = savedInstanceState?.getString(ORIGIN)
        if (savedInstanceState?.getBoolean(DEMO) == true) startDemo()
        else if (savedInstanceState != null || !follow(intent)) {
            val store = hostStore()
            (kept?.let(store::host) ?: store.hosts.firstOrNull())?.let { connect(HostAddress.of(it.origin)!!) }
            // Connecting closes the list of computers, which the launcher's shortcut asked for.
            if (savedInstanceState == null && intent.action == ACTION_COMPUTERS) showComputers()
        }
        render()

        // While the connection is lost, ask until the computer is back.
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.RESUMED) {
                while (true) {
                    delay(3000)
                    val waiting = host?.takeIf { phase == Phase.FAILED } ?: continue
                    if (Health.check(waiting.origin).isGood && phase == Phase.FAILED && host == waiting) reload()
                }
            }
        }
    }

    /** The page and the views around it, in the colours the device has now. */
    private fun build() {
        (page.web.parent as? ViewGroup)?.removeView(page.web)
        demoBar = bar(
            TextView(this).apply { text = "Demo — made-up projects. Nothing is sent." },
            button("App") { showComputers() },
            button("Leave Demo") { leaveDemo() },
        )
        sharedBar = LinearLayout(this)
        over = FrameLayout(this)
        root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(demoBar, MATCH_PARENT, WRAP_CONTENT)
            val middle = FrameLayout(context)
            middle.addView(page.web, page.layout())
            middle.addView(over, MATCH_PARENT, MATCH_PARENT)
            addView(middle, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
            addView(sharedBar, MATCH_PARENT, WRAP_CONTENT)
        }
        setContentView(root)
        // The window keeps clear of the bars, the notch and the keyboard, so the page doesn't have to.
        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            val taken = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime())
            view.setPadding(taken.left, taken.top, taken.right, taken.bottom)
            WindowInsetsCompat.CONSUMED
        }
    }

    /** Turning the device changes nothing here. Day and night do, and the page must not load again for that. */
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val now = newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK
        if (now == night) return
        night = now
        theme.applyStyle(R.style.Theme_NBCode, true)
        window.setBackgroundDrawableResource(R.color.background)
        build()
        cover?.let {
            it.dismiss()
            cover = Lock.cover(this) { unlock() }
        }
        screen = ""
        render()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        follow(intent)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(ORIGIN, host?.origin)
        outState.putBoolean(DEMO, isDemo)
    }

    override fun onResume() {
        super.onResume()
        secure()
        if (Lock.isLocked(this)) {
            if (cover == null) cover = Lock.cover(this) { unlock() }
            if (!hasAsked) {
                hasAsked = true
                unlock()
            }
        } else {
            uncover()
        }
        // Another window may have changed the computers, or somebody the settings of the device.
        hostsChanged()
        shownOrigin?.let { if (page.isSupported && isReady) page.place(it) }
        sharedProblem = ""
        render()
    }

    override fun onStop() {
        super.onStop()
        hasAsked = false
    }

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        cover?.dismiss()
        page.destroy()
        super.onDestroy()
    }

    // Which computer

    /** A link, a tapped notice or the launcher's shortcut. True when it chose what to show. */
    private fun follow(intent: Intent): Boolean {
        val link = intent.data
        val origin = intent.getStringExtra(ORIGIN)
        if (intent.action == ACTION_COMPUTERS) {
            showComputers()
            return false
        }
        // A tapped notice. But any app and any website can send the same, so it counts only for a computer that is known.
        if (origin != null) {
            val address = HostAddress.of(origin) ?: return false
            if (!isListed(address.origin)) return propose(address)
            val path = intent.getStringExtra(PATH)?.takeIf { it.startsWith("/") } ?: "/"
            if (host?.origin == address.origin) {
                showComputers(false)
                page.open(address.origin, path, isReady)
            } else {
                connect(HostAddress.of(address.origin + path) ?: address)
            }
            return true
        }
        if (link?.scheme?.lowercase() != "nbcode") return false
        val address = HostAddress.of(link.toString()) ?: return false
        if (!isListed(address.origin)) return propose(address)
        connect(address)
        return true
    }

    /** Asks before a computer this device doesn't know is shown: any website or printed code could have asked for it. */
    private fun propose(address: HostAddress): Boolean {
        AlertDialog.Builder(this)
            .setTitle("Connect to this computer?")
            .setMessage("This opens ${address.origin}. Connect only if it is yours.")
            .setPositiveButton("Connect") { _, _ -> connect(address) }
            .setNegativeButton("Cancel", null)
            .show()
        return false
    }

    fun isListed(origin: String?) = origin != null && hostStore().host(origin) != null

    fun remove(computer: Host) {
        hostStore().remove(computer)
        hostsChanged()
        // After the page has left it.
        page.forget(computer.origin)
        showComputers()
    }

    fun connect(address: HostAddress) {
        isShowingComputers = false
        isDemo = false
        host = hostStore().use(address.origin)
        page.load(address.open)
        render()
    }

    fun startDemo() {
        isShowingComputers = false
        host = null
        isDemo = true
        page.load(DEMO_START)
        render()
    }

    private fun leaveDemo() {
        isDemo = false
        page.blank()
        hostStore().hosts.firstOrNull()?.let { connect(HostAddress.of(it.origin)!!) }
        render()
    }

    /** A computer's name or address was changed, or it was removed. */
    fun hostsChanged() {
        val shown = host ?: return
        val store = hostStore()
        val same = store.host(shown.origin)
        val next = store.hosts.firstOrNull()
        if (same != null) {
            host = same
        } else if (next != null) {
            connect(HostAddress.of(next.origin)!!)
        } else {
            host = null
            page.blank()
        }
        render()
    }

    // The page

    fun reload() {
        if (isDemo) page.load(DEMO_START) else host?.let { page.reload(it.origin + "/") }
        render()
    }

    fun clearCache() {
        // Not the page's storage: it has the key that lets this device in.
        page.web.clearCache(true)
        reload()
    }

    fun connecting() = to(Phase.CONNECTING)
    fun ready() = to(Phase.READY)
    fun failed(why: String) {
        problem = why
        to(Phase.FAILED)
    }

    private fun to(next: Phase) {
        phase = next
        render()
        // NB Code has shortcuts of its own, and only hears them while the page has the keyboard.
        if (next == Phase.READY) page.web.requestFocus()
    }

    fun colour(text: String) {
        val colour = runCatching { Color.parseColor(text) }.getOrNull() ?: return
        pageColour = colour
        getSharedPreferences("app", MODE_PRIVATE).edit().putInt("background", colour).apply()
        paint()
    }

    // Around the page

    fun showComputers(show: Boolean = true) {
        isShowingComputers = show
        screen = ""
        render()
    }

    fun scan() {
        scanner.launch(Intent(this, ScannerActivity::class.java))
    }

    fun newWindow() {
        startActivity(
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_DOCUMENT or Intent.FLAG_ACTIVITY_MULTIPLE_TASK or Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT),
        )
    }

    fun openOutside(url: Uri) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, url))
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, "Nothing on this device opens that.", Toast.LENGTH_LONG).show()
        }
    }

    /** Puts the screen that belongs to what is going on over the page, or takes it away. */
    private fun render() {
        if (!::over.isInitialized) return
        demoBar.visibility = if (isDemo) View.VISIBLE else View.GONE
        val next = when {
            isShowingComputers -> "computers"
            isDemo -> ""
            host == null -> "welcome"
            phase == Phase.READY -> ""
            else -> "$phase ${host?.name} $problem"
        }
        if (next != screen || next.isEmpty()) {
            screen = next
            over.removeAllViews()
            over.visibility = if (next.isEmpty()) View.GONE else View.VISIBLE
            if (next.isNotEmpty()) {
                over.addView(
                    when (next) {
                        "computers" -> computersScreen()
                        "welcome" -> welcomeScreen()
                        else -> connectionScreen()
                    },
                    MATCH_PARENT,
                    MATCH_PARENT,
                )
            }
        }
        renderShared()
        paint()
    }

    private fun paint() {
        val colour = if (screen.isEmpty()) pageColour else getColor(R.color.background)
        over.setBackgroundColor(getColor(R.color.background))
        root.setBackgroundColor(colour)
        page.web.setBackgroundColor(pageColour)
        val isLight = Color.luminance(colour) > 0.3
        WindowCompat.getInsetsController(window, root).apply {
            isAppearanceLightStatusBars = isLight
            isAppearanceLightNavigationBars = isLight
        }
    }

    private fun bar(label: TextView, vararg buttons: View) = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(dp(16), dp(4), dp(8), dp(4))
        setBackgroundColor(getColor(R.color.background))
        addView(label, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        buttons.forEach { addView(it) }
    }

    // Shared into the app

    private fun renderShared() {
        val shared = Shares.items(this)
        sharedBar.removeAllViews()
        if (shared.isEmpty() || screen.isNotEmpty() || !isReady) return
        val one = shared.singleOrNull()
        val name = if (one == null) "${shared.size} shared things" else if (Shares.isText(one)) "Shared text" else one.name
        val label = TextView(this).apply { text = listOf(name, sharedProblem).filter { it.isNotEmpty() }.joinToString("\n") }
        sharedBar.addView(
            bar(
                label,
                button("Add to Message") { addShared(shared) },
                button("Discard") {
                    Shares.clear(this)
                    render()
                },
            ),
            MATCH_PARENT,
            WRAP_CONTENT,
        )
    }

    /** Puts it into the message box. Sending it stays with the person. */
    private fun addShared(shared: List<File>) {
        val given = Shares.forPage(shared)
        if (given == null) {
            sharedProblem = "That is more than 25 MB. Add it from the message box instead."
            return render()
        }
        page.web.evaluateJavascript("window.__nbShare ? window.__nbShare($given) : false") { added ->
            if (added == "true") Shares.clear(this) else sharedProblem = "Open a thread first, then add it."
            render()
        }
    }

    // Permissions, files

    fun withPermission(name: String, then: (Boolean) -> Unit) {
        if (checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED) return then(true)
        // One question at a time.
        if (permitted != null) return then(false)
        permitted = then
        isChoosing = true
        permission.launch(name)
    }

    fun chooseFiles(callback: ValueCallback<Array<Uri>>, params: WebChromeClient.FileChooserParams) {
        chosen?.onReceiveValue(null)
        chosen = callback
        // The camera is for the computers in the list, not for whatever else the window may have gone to.
        if (!isListed(page.web.url?.let(HostAddress::originOf))) return browse(params)
        val isForPictures = params.acceptTypes.all { it.isEmpty() } || params.acceptTypes.any { it.startsWith("image/") }
        if (!isForPictures) return browse(params)
        AlertDialog.Builder(this)
            .setItems(arrayOf("Take a photo", "Choose files")) { _, which ->
                if (which == 1) browse(params) else withPermission(Manifest.permission.CAMERA) { if (it) takePhoto() else give(emptyList()) }
            }
            .setOnCancelListener { give(emptyList()) }
            .show()
    }

    private fun browse(params: WebChromeClient.FileChooserParams) {
        val intent = params.createIntent()
        if (params.mode == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE) intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        isChoosing = true
        try {
            files.launch(intent)
        } catch (_: ActivityNotFoundException) {
            give(emptyList())
        }
    }

    private fun takePhoto() {
        val file = File(cacheDir, "camera").apply { mkdirs() }.resolve("photo-${UUID.randomUUID()}.jpg")
        photo = FileProvider.getUriForFile(this, "$packageName.files", file)
        isChoosing = true
        try {
            camera.launch(photo!!)
        } catch (_: ActivityNotFoundException) {
            give(emptyList())
        }
    }

    private fun give(uris: List<Uri>) {
        isChoosing = false
        chosen?.onReceiveValue(uris.takeIf { it.isNotEmpty() }?.toTypedArray())
        chosen = null
    }

    /** A file the page saves: the web view can't, so it goes to Downloads from here. */
    fun save(name: String, type: String, base64: String) = keep(name, type) { out -> out.write(Base64.decode(base64, Base64.DEFAULT)) }

    fun saveFrom(address: String, name: String, type: String) {
        val cookies = CookieManager.getInstance().getCookie(address)
        keep(name, type) { out ->
            val connection = URL(address).openConnection() as HttpURLConnection
            cookies?.let { connection.setRequestProperty("Cookie", it) }
            check(connection.responseCode == 200)
            connection.inputStream.use { it.copyTo(out) }
        }
    }

    private fun keep(name: String, type: String, write: (java.io.OutputStream) -> Unit) {
        thread {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, name.replace('/', '_').ifEmpty { "download" })
                put(MediaStore.Downloads.MIME_TYPE, type.substringBefore(';').ifEmpty { "application/octet-stream" })
            }
            var to: Uri? = null
            val saved = runCatching {
                to = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                contentResolver.openOutputStream(to!!)!!.use(write)
            }.isSuccess
            if (!saved) to?.let { contentResolver.delete(it, null, null) }
            runOnUiThread {
                Toast.makeText(this, if (saved) "Saved to Downloads: $name" else "The file could not be saved.", Toast.LENGTH_LONG).show()
            }
        }
    }

    // Lock

    private fun unlock() = Lock.unlock(this) { uncover() }

    private fun uncover() {
        cover?.dismiss()
        cover = null
    }

    /** With the lock on, the list of recent apps shows nothing of NB Code. */
    fun secure() {
        if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(!Lock.isOn(this))
        else if (Lock.isOn(this)) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        else window.clearFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
    }

    // Keyboard

    // The web view takes keys before `onKeyDown` would see them. Lint mistakes this for a call into AndroidX.
    @SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.action != KeyEvent.ACTION_DOWN || !event.isCtrlPressed || event.repeatCount > 0) return super.dispatchKeyEvent(event)
        val shift = event.isShiftPressed
        when {
            event.keyCode == KeyEvent.KEYCODE_R && !shift -> reload()
            event.keyCode == KeyEvent.KEYCODE_H && shift -> showComputers()
            event.keyCode == KeyEvent.KEYCODE_Q && shift -> scan()
            event.keyCode == KeyEvent.KEYCODE_N && event.isAltPressed -> newWindow()
            event.keyCode == KeyEvent.KEYCODE_LEFT_BRACKET && !shift -> page.web.goBack()
            event.keyCode == KeyEvent.KEYCODE_RIGHT_BRACKET && !shift -> page.web.goForward()
            else -> return super.dispatchKeyEvent(event)
        }
        return true
    }

    override fun onProvideKeyboardShortcuts(groups: MutableList<KeyboardShortcutGroup>, menu: Menu?, deviceId: Int) {
        val ctrl = KeyEvent.META_CTRL_ON
        val shift = ctrl or KeyEvent.META_SHIFT_ON
        groups.add(
            KeyboardShortcutGroup(
                "NB Code",
                listOf(
                    KeyboardShortcutInfo("Reload", KeyEvent.KEYCODE_R, ctrl),
                    KeyboardShortcutInfo("Switch Computer", KeyEvent.KEYCODE_H, shift),
                    KeyboardShortcutInfo("Scan QR Code", KeyEvent.KEYCODE_Q, shift),
                    KeyboardShortcutInfo("New Window", KeyEvent.KEYCODE_N, ctrl or KeyEvent.META_ALT_ON),
                    KeyboardShortcutInfo("Back", KeyEvent.KEYCODE_LEFT_BRACKET, ctrl),
                    KeyboardShortcutInfo("Forward", KeyEvent.KEYCODE_RIGHT_BRACKET, ctrl),
                ),
            ),
        )
    }

    companion object {
        const val ORIGIN = "origin"
        const val PATH = "path"
        private const val DEMO = "demo"
        private const val ACTION_COMPUTERS = "com.norfbay.nbcode.COMPUTERS"
    }
}
