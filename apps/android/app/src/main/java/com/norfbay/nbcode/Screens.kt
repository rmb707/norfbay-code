package com.norfbay.nbcode

import android.app.AlertDialog
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.view.Gravity
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Switch
import android.widget.Toast
import androidx.browser.customtabs.CustomTabsIntent
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val TAILSCALE = "com.tailscale.ipn"

/** Before the first computer. */
fun MainActivity.welcomeScreen(): View = centred(
    column(
        title("Connect to your computer"),
        body("On the computer, open NB Code and go to Settings, Phone and tablet. Scan the code you find there."),
        button("Scan QR Code", ::scan),
        addressForm(),
        tailscale(),
        button("Try the Demo", ::startDemo),
        note("No computer at hand? Look around with made-up projects. Nothing is sent anywhere."),
        gap = 16,
    ),
)

/** While the page isn't there: what it waits for, and what helps. */
fun MainActivity.connectionScreen(): View {
    val isFailed = phase == MainActivity.Phase.FAILED
    val name = host?.name.orEmpty()
    val content = column(
        ProgressBar(this),
        title(if (isFailed) "Can’t reach $name" else "Connecting to $name…"),
    )
    content.gravity = Gravity.CENTER_HORIZONTAL
    if (isFailed) {
        content.add(body(problem))
        content.add(body("NB Code opens by itself as soon as the computer answers."))
    }
    content.add(tailscale())
    content.add(button("Reconnect", ::reload))
    content.add(button("Switch Computer") { showComputers() })
    val screen = centred(content)
    // A good connection is faster than this, and shows nothing in between.
    if (!isFailed) {
        content.visibility = View.INVISIBLE
        lifecycleScope.launch {
            delay(800)
            content.visibility = View.VISIBLE
        }
    }
    return screen
}

/** Switch, change, add and remove computers, and what only the app can do. */
fun MainActivity.computersScreen(): View {
    val content = column(title("Computers"), button("Done") { showComputers(false) })
    for (computer in hostStore().hosts) {
        val isOpen = computer.origin == host?.origin
        val state = note("Looking…")
        content.add(button(if (isOpen) "✓ ${computer.name}" else computer.name) {
            if (isOpen) showComputers(false) else connect(HostAddress.of(computer.origin)!!)
        }, 20)
        content.add(note(computer.shortAddress), 0)
        content.add(state, 0)
        val actions = LinearLayout(this)
        actions.gravity = Gravity.CENTER
        actions.addView(button("Edit") { edit(computer) })
        actions.addView(button("Remove") { remove(computer) })
        content.add(actions, 0)
        lifecycleScope.launch {
            val found = Health.check(computer.origin)
            state.text = found.text
            state.setTextColor(if (found.isGood) Color.rgb(60, 160, 90) else Color.rgb(220, 90, 70))
            state.alpha = 1f
        }
    }
    content.add(body("Add a computer"), 24)
    content.add(button("Scan QR Code", ::scan))
    content.add(addressForm())

    content.add(body("This app"), 24)
    content.add(
        Switch(this).apply {
            text = "Lock with fingerprint, face or screen lock"
            isChecked = Lock.isOn(context)
            setOnClickListener {
                val on = isChecked
                // It only moves once the person has shown that it is them.
                isChecked = !on
                if (!Lock.canAsk(context)) {
                    Toast.makeText(context, "Set a screen lock on this device first.", Toast.LENGTH_LONG).show()
                } else {
                    Lock.set(this@computersScreen, on) {
                        isChecked = on
                        secure()
                    }
                }
            }
        },
    )
    content.add(note("Notices arrive only while NB Code is open here. When it’s closed, nothing arrives. For notices at any time, open NB Code in Chrome over Tailscale, add it to the home screen and turn on notifications there."))
    // The stores want a way to report what an AI wrote, without leaving the app.
    content.add(button("Report an AI Answer") { CustomTabsIntent.Builder().build().launchUrl(this, Uri.parse("https://norfbay.com/contact")) })
    content.add(button("Privacy Policy") { openOutside(Uri.parse("https://norfbay.com/privacy")) })
    content.add(button("New Window", ::newWindow))
    if (host != null) {
        content.add(button("Reload") {
            showComputers(false)
            reload()
        }, 24)
        content.add(button("Clear cache and reload") {
            showComputers(false)
            clearCache()
        })
    }
    content.add(tailscale(), 24)
    return centred(content)
}

private fun MainActivity.edit(computer: Host) {
    val name = field("Name", computer.name)
    val address = field("Address", computer.origin)
    AlertDialog.Builder(this)
        .setTitle("Edit computer")
        .setView(column(name, address))
        .setPositiveButton("Save") { _, _ ->
            val to = HostAddress.of(address.text.toString())
            if (to == null) {
                Toast.makeText(this, "This isn’t an address of NB Code.", Toast.LENGTH_LONG).show()
                return@setPositiveButton
            }
            val isOpen = computer.origin == host?.origin
            hostStore().change(computer, name.text.toString(), to)
            if (isOpen) connect(to) else hostsChanged()
            showComputers()
        }
        .setNegativeButton("Cancel", null)
        .show()
}

/** An address by hand. It is asked before it is kept. */
private fun MainActivity.addressForm(): View {
    val address = field("https://computer.tailnet.ts.net:7337")
    val problem = warning()
    var isChecking = false
    fun check() {
        if (isChecking) return
        val wanted = HostAddress.of(address.text.toString())
        if (wanted == null) {
            val isPlain = address.text.trim().startsWith("http://", ignoreCase = true)
            problem.text = if (isPlain) "Use https there. Plain http works only at home or over Tailscale." else "This isn’t an address of NB Code."
            return
        }
        isChecking = true
        problem.text = "Looking…"
        lifecycleScope.launch {
            val found = Health.check(wanted.origin)
            isChecking = false
            if (found.isGood) connect(wanted) else problem.text = found.text
        }
    }
    address.imeOptions = EditorInfo.IME_ACTION_GO
    address.setOnEditorActionListener { _, _, _ ->
        check()
        true
    }
    val buttons = LinearLayout(this)
    buttons.gravity = Gravity.CENTER
    buttons.addView(button("Paste") {
        val pasted = getSystemService(ClipboardManager::class.java).primaryClip?.getItemAt(0)?.coerceToText(this)?.toString()?.trim()
        if (pasted.isNullOrEmpty()) return@button
        address.setText(pasted)
        check()
    })
    buttons.addView(button("Connect") { check() })
    return column(address, buttons, problem, gap = 4).apply { setPadding(0, 0, 0, 0) }
}

/** Whether Tailscale is on, and the way to turn it on. */
private fun MainActivity.tailscale(): View {
    val isOn = hasTailscale()
    val status = note(if (isOn) "Tailscale is connected" else "Tailscale is off on this device")
    if (isOn) return status
    val app = packageManager.getLaunchIntentForPackage(TAILSCALE)
    val open = button(if (app != null) "Open Tailscale" else "Get Tailscale") {
        if (app != null) startActivity(app.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        else openOutside(Uri.parse("https://play.google.com/store/apps/details?id=$TAILSCALE"))
    }
    return column(status, open, gap = 4).apply { setPadding(0, 0, 0, 0) }
}
