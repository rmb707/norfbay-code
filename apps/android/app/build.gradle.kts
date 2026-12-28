import org.gradle.process.ExecOperations
import javax.inject.Inject

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// One version with NB Code itself.
val nbCode = Regex(""""version": "(\d+)\.(\d+)\.(\d+)"""").find(rootProject.file("../web/package.json").readText())!!
val (major, minor, patch) = nbCode.destructured

// The key that Google knows uploads by. `release.sh` takes it from the Keychain; there is no other way to sign a release.
val uploadKey: String? = System.getenv("NBCODE_UPLOAD_KEYSTORE")
val uploadPassword: String? = System.getenv("NBCODE_UPLOAD_PASSWORD")

android {
    namespace = "com.norfbay.nbcode"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.norfbay.nbcode"
        minSdk = 29
        targetSdk = 36
        versionCode = major.toInt() * 10000 + minor.toInt() * 100 + patch.toInt()
        versionName = "$major.$minor.$patch"
    }
    signingConfigs {
        if (uploadKey != null && uploadPassword != null) create("upload") {
            storeFile = file(uploadKey)
            storePassword = uploadPassword
            keyAlias = "upload"
            keyPassword = uploadPassword
        }
    }
    buildTypes {
        release {
            signingConfig = signingConfigs.findByName("upload")
        }
    }
    buildFeatures { buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    lint { abortOnError = true }
}

// Without the key a release must not be built at all: an unsigned one, or one with the debug key, could be taken for good.
gradle.taskGraph.whenReady {
    val releases = allTasks.any { it.project == project && it.name in listOf("assembleRelease", "bundleRelease", "packageRelease", "packageReleaseBundle", "signReleaseBundle") }
    if (releases && (uploadKey == null || uploadPassword == null || !file(uploadKey).isFile)) {
        throw GradleException("The upload key is missing, so no release is built. Run apps/android/release.sh, which takes it from the Keychain.")
    }
}

/** The script that runs in NB Code's page, and the demo: both are shared with the app for iPhone and iPad. */
abstract class PackPage @Inject constructor(private val run: ExecOperations) : DefaultTask() {
    @get:InputDirectory abstract val mobile: DirectoryProperty
    @get:InputDirectory abstract val web: DirectoryProperty
    @get:OutputDirectory abstract val assets: DirectoryProperty

    @TaskAction
    fun pack() {
        val to = assets.get().asFile
        to.deleteRecursively()
        to.mkdirs()
        mobile.get().file("page.js").asFile.copyTo(to.resolve("page.js"))
        run.exec { commandLine(mobile.get().file("demo/pack.sh").asFile.path, to.resolve("demo").path) }
    }
}

val packPage = tasks.register<PackPage>("packPage") {
    mobile.set(rootProject.file("../mobile"))
    web.set(rootProject.file("../web/dist"))
}
androidComponents.onVariants { it.sources.assets?.addGeneratedSourceDirectory(packPage, PackPage::assets) }

dependencies {
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.browser:browser:1.8.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.9.0")
    implementation("androidx.webkit:webkit:1.13.0")
    implementation("androidx.camera:camera-camera2:1.4.2")
    implementation("androidx.camera:camera-lifecycle:1.4.2")
    implementation("androidx.camera:camera-view:1.4.2")
    implementation("com.google.zxing:core:3.5.3")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
