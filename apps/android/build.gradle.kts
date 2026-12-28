plugins {
    id("com.android.application") version "8.9.2" apply false
    id("org.jetbrains.kotlin.android") version "2.1.20" apply false
}

// `-PbuildIn=/a/folder` puts everything that is built somewhere else, for a disk with little room.
providers.gradleProperty("buildIn").orNull?.let { folder ->
    allprojects { layout.buildDirectory.set(file("$folder/$name")) }
}
