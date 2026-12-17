plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// FCM needs your Firebase project's google-services.json next to this file. Without it, the app
// has no push wakes (debug builds hand out dev tickets the relay just prints).
if (file("google-services.json").exists()) apply(plugin = "com.google.gms.google-services")

android {
    namespace = "com.example.messenger"
    compileSdk = 37

    defaultConfig {
        applicationId = "com.example.messenger"
        minSdk = 30
        targetSdk = 36
        versionCode = 1
        versionName = "1.0"
        buildConfigField("String", "RELAY_URL", "\"${property("relayUrl")}\"")
        buildConfigField("String", "RELAY_KEY", "\"${property("relayKey")}\"")
        ndk { abiFilters += "arm64-v8a" }  // scripts/build-android.sh builds only this one
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
}

dependencies {
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.compose.material3:material3:1.5.0")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.11.1")
    implementation("androidx.navigation3:navigation3-runtime:1.2.2")
    implementation("androidx.navigation3:navigation3-ui:1.2.2")  // list -> chat: slides and predictive back
    implementation("androidx.lifecycle:lifecycle-process:2.11.1")
    implementation("com.squareup.okhttp3:okhttp:5.5.1")
    implementation("net.java.dev.jna:jna:5.19.1@aar")  // the UniFFI bindings call the Rust core through JNA
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")  // QR codes: show and scan
    implementation("com.google.firebase:firebase-messaging:26.0.3")  // wake pushes
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("androidx.test:core:1.7.0")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
}
