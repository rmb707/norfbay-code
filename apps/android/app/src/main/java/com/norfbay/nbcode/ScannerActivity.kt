package com.norfbay.nbcode

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import android.view.Gravity
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.google.zxing.BinaryBitmap
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.Executors

/** The text of a QR code in a camera picture's brightness, whose rows may be longer than the picture is wide. */
fun readQr(luma: ByteArray, rowStride: Int, width: Int, height: Int): String? {
    val source = PlanarYUVLuminanceSource(luma, rowStride, height, 0, 0, width, height, false)
    return runCatching { QRCodeReader().decode(BinaryBitmap(HybridBinarizer(source))).text }.getOrNull()
}

/** Reads the code from Settings, Phone and tablet. */
class ScannerActivity : ComponentActivity() {
    private val reading = Executors.newSingleThreadExecutor()
    private var isDone = false
    private lateinit var hint: TextView

    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        if (allowed) show() else refused()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)) {
            setContentView(centred(column(title("No camera"), body("Type or paste the address instead."), button("Back", ::finish))))
        } else if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            show()
        } else if (savedInstanceState == null) {
            permission.launch(Manifest.permission.CAMERA)
        }
    }

    override fun onDestroy() {
        reading.shutdown()
        super.onDestroy()
    }

    private fun refused() = setContentView(
        centred(
            column(
                title("The camera is off for NB Code"),
                button("Open Settings") {
                    startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)))
                    finish()
                },
                button("Back", ::finish),
            ),
        ),
    )

    private fun show() {
        val preview = PreviewView(this)
        hint = TextView(this).apply {
            text = "On the computer: NB Code, Settings, Phone and tablet"
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.argb(170, 0, 0, 0))
            gravity = Gravity.CENTER
            setPadding(dp(16), dp(10), dp(16), dp(10))
        }
        val screen = FrameLayout(this)
        screen.addView(preview, MATCH_PARENT, MATCH_PARENT)
        screen.addView(hint, FrameLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply {
            setMargins(dp(24), dp(24), dp(24), dp(48))
        })
        screen.addView(button("Cancel", ::finish), FrameLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.TOP or Gravity.END).apply {
            setMargins(dp(12), dp(12), dp(12), dp(12))
        })
        ViewCompat.setOnApplyWindowInsetsListener(screen) { view, insets ->
            val taken = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            view.setPadding(taken.left, taken.top, taken.right, taken.bottom)
            WindowInsetsCompat.CONSUMED
        }
        setContentView(screen)

        val cameras = ProcessCameraProvider.getInstance(this)
        cameras.addListener({
            val camera = cameras.get()
            val shown = Preview.Builder().build().also { it.surfaceProvider = preview.surfaceProvider }
            val analysis = ImageAnalysis.Builder().setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
            analysis.setAnalyzer(reading, ::look)
            val which = if (camera.hasCamera(CameraSelector.DEFAULT_BACK_CAMERA)) CameraSelector.DEFAULT_BACK_CAMERA else CameraSelector.DEFAULT_FRONT_CAMERA
            runCatching {
                camera.unbindAll()
                camera.bindToLifecycle(this, which, shown, analysis)
            }.onFailure { hint.text = "The camera could not be started. Type or paste the address instead." }
        }, mainExecutor)
    }

    private fun look(image: ImageProxy) {
        image.use {
            val plane = it.planes[0]
            val luma = ByteArray(plane.rowStride * it.height)
            plane.buffer.get(luma, 0, minOf(plane.buffer.remaining(), luma.size))
            val text = readQr(luma, plane.rowStride, it.width, it.height) ?: return
            runOnUiThread { found(text) }
        }
    }

    private fun found(text: String) {
        if (isDone) return
        if (HostAddress.of(text) == null) {
            hint.text = "This code isn’t from NB Code."
            return
        }
        isDone = true
        setResult(RESULT_OK, Intent().putExtra(TEXT, text))
        finish()
    }

    companion object {
        const val TEXT = "text"
    }
}
