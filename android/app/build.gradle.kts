import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Release signing. Reads keystore path/passwords from android/keystore.properties
// (gitignored) or, if absent, from env vars (WEYLUS_KEYSTORE / WEYLUS_KEYSTORE_PASSWORD /
// WEYLUS_KEY_ALIAS / WEYLUS_KEY_PASSWORD). Create a keystore once with:
//   keytool -genkeypair -v -keystore weylus-release.jks -alias weylus \
//     -keyalg RSA -keysize 2048 -validity 10000
// then put in android/keystore.properties:
//   storeFile=weylus-release.jks
//   storePassword=...
//   keyAlias=weylus
//   keyPassword=...
val keystorePropsFile = rootProject.file("keystore.properties")
val keystoreProps = Properties().apply {
    if (keystorePropsFile.exists()) keystorePropsFile.inputStream().use { load(it) }
}
fun signingProp(key: String, env: String): String? =
    keystoreProps.getProperty(key) ?: System.getenv(env)
val hasReleaseSigning =
    signingProp("storeFile", "WEYLUS_KEYSTORE") != null

android {
    namespace = "com.weylus.shell"
    compileSdk = 34
    buildToolsVersion = "35.0.0"

    defaultConfig {
        applicationId = "com.weylus.shell"
        minSdk = 26
        targetSdk = 34
        versionCode = 3
        versionName = "1.0.2"
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(signingProp("storeFile", "WEYLUS_KEYSTORE")!!)
                storePassword = signingProp("storePassword", "WEYLUS_KEYSTORE_PASSWORD")
                keyAlias = signingProp("keyAlias", "WEYLUS_KEY_ALIAS")
                keyPassword = signingProp("keyPassword", "WEYLUS_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // ponytail: falls back to the debug keystore when no release keystore is
            // configured so devs can still run assembleRelease; a shareable installer
            // MUST ship a release-signed apk (build_release.ps1 warns if this fires).
            signingConfig = if (hasReleaseSigning)
                signingConfigs.getByName("release")
            else
                signingConfigs.getByName("debug")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    // WebView shell needs nothing; the native-decode path (NativeStreamActivity) needs a
    // WebSocket client. OkHttp is the standard Android choice and has no AndroidX dependency
    // (this project sets android.useAndroidX=false), so it drops in cleanly.
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
}
