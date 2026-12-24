import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.kotlin.plugin.serialization")
}

val appVersionCode = (findProperty("lume.versionCode") as String?)?.toInt() ?: 1
val appVersionName = (findProperty("lume.versionName") as String?) ?: "0.1.0-dev"
val appIdSuffix = (findProperty("lume.appIdSuffix") as String?) ?: ""
val signingFile = (findProperty("lume.signing") as String?)?.let { file(it) }
// -Plume.unsigned=true: a release with no signature at all (not even the debug one), to be
// signed later outside the build, where the release key lives.
val unsignedRelease = (findProperty("lume.unsigned") as String?) == "true"

// An app of before the pair's key takes commands from the relay again: a release must never get a
// number that an older one can go over.
gradle.taskGraph.whenReady {
    val packs = listOf("packageRelease", "packageReleaseBundle")
    if (findProperty("lume.versionCode") == null && allTasks.any { it.project == project && it.name in packs }) {
        throw GradleException("a release needs -Plume.versionCode")
    }
}

android {
    namespace = "com.lume.connect"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.lume.connect" + appIdSuffix
        minSdk = 31
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName
        if (appIdSuffix.isNotEmpty()) {
            resValue("string", "app_name", "Lume Dev")
        }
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
    buildFeatures {
        compose = true
        aidl = true
        buildConfig = true
    }
}

dependencies {
    implementation(project(":sdk"))
    implementation(project(":universal"))
    implementation(project(":brand"))
    implementation(project(":routines"))

    val composeBom = platform("androidx.compose:compose-bom:2025.02.00")
    implementation(composeBom)

    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.activity:activity-compose:1.10.1")

    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.1")
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.8.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")

    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")

    testImplementation("junit:junit:4.13.2")
    // org.json in android.jar is a stub on the JVM: the handshake tests need the real one.
    testImplementation("org.json:json:20240303")
}
