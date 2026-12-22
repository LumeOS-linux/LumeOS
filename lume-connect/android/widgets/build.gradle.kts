import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val appVersionCode = (findProperty("lume.versionCode") as String?)?.toInt() ?: 1
val appVersionName = (findProperty("lume.versionName") as String?) ?: "0.1.0-dev"
val signingFile = (findProperty("lume.signing") as String?)?.let { file(it) }
// As in :app: a release with no signature, signed later where the release key lives.
val unsignedRelease = (findProperty("lume.unsigned") as String?) == "true"

// The last com.lume.widgets. The routines live in Lume now; this one runs nothing and only hands
// the old settings over to it (HandoverProvider), then can be uninstalled.
android {
    namespace = "com.lume.widgets"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.lume.widgets"
        minSdk = 31
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName
    }

    signingConfigs {
        if (signingFile != null && signingFile.exists()) {
            val props = Properties().apply { signingFile.inputStream().use { load(it) } }
            create("release") {
                storeFile = File(signingFile.parentFile, props.getProperty("storeFile"))
                storePassword = props.getProperty("storePassword")
                keyAlias = props.getProperty("keyAlias")
                keyPassword = props.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = if (unsignedRelease) null
                else signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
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
