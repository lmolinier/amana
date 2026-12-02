plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "fr.sentiens.amana"
    compileSdk = 35
    defaultConfig {
        applicationId = "fr.sentiens.amana"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.5.1"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    buildTypes { release { isMinifyEnabled = false } }
    sourceSets["main"].java.srcDir("src/main/generated")
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}

dependencies {
    // UniFFI's Kotlin bindings load the Rust library through JNA.
    implementation("net.java.dev.jna:jna:5.14.0@aar")
    implementation("androidx.core:core-ktx:1.15.0")
    // Periodic and event-triggered background work for the photo backup.
    implementation("androidx.work:work-runtime-ktx:2.10.0")
}
