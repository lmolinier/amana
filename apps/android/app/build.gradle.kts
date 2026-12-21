plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "fr.sentiens.amana"
    compileSdk = 36
    defaultConfig {
        applicationId = "eu.molinier.amana"
        minSdk = 26
        targetSdk = 36
        // CI passes the release version: -PversionName=0.5.2 -PversionCode=502. Without it, a local build
        // takes the version of the workspace, so that the "about" of the app is not a stale number.
        val workspaceVersion = rootProject.file("../../apps/amana/Cargo.toml").readLines()
            .firstNotNullOfOrNull { Regex("""^version\s*=\s*"([^"]+)"""").find(it)?.groupValues?.get(1) } ?: "0.0.0"
        versionCode = (project.findProperty("versionCode") as String?)?.toInt() ?: 1
        versionName = (project.findProperty("versionName") as String?) ?: workspaceVersion
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
            // The native symbols (function names of the Rust engine) go into the bundle: the Play Console reads
            // them there to make the crash reports of the native code readable.
            debugSymbolLevel = "SYMBOL_TABLE"
        }
    }
    // A release is signed with the keystore of ANDROID_KEYSTORE_FILE (and _PASSWORD, ANDROID_KEY_ALIAS,
    // ANDROID_KEY_PASSWORD); without it, only the debug build (signed with the debug key) exists.
    val keystore = System.getenv("ANDROID_KEYSTORE_FILE")
    if (!keystore.isNullOrEmpty()) {
        signingConfigs.create("release") {
            storeFile = file(keystore)
            storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
            keyAlias = System.getenv("ANDROID_KEY_ALIAS")
            keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            if (!keystore.isNullOrEmpty()) signingConfig = signingConfigs.getByName("release")
        }
    }
    sourceSets["main"].java.srcDir("src/main/generated")
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
}

dependencies {
    // UniFFI's Kotlin bindings load the Rust library through JNA.
    implementation("net.java.dev.jna:jna:5.14.0@aar")
    implementation("androidx.core:core-ktx:1.15.0")
    // ComponentActivity: the back dispatcher and the activity result API, in place of the deprecated calls.
    implementation("androidx.activity:activity:1.8.0")
    // View models (state that outlives the activity) and live data, already part of the activity library.
    implementation("androidx.lifecycle:lifecycle-viewmodel:2.6.2")
    implementation("androidx.lifecycle:lifecycle-livedata:2.6.2")
    implementation("androidx.recyclerview:recyclerview:1.3.2")
    // Periodic and event-triggered background work for the photo backup.
    implementation("androidx.work:work-runtime-ktx:2.10.0")
    // Scans the pairing QR code (offline, no Google services); asks for the camera when used.
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
}
