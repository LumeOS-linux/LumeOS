plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// "Lume Connect (dev)": the universal module alone, as its own package, to test file
// drag on a device beside an installed Lume Connect signed with another key. No
// services, no shared permissions: it cannot clash with the real app.
// lume-universal tries com.lume.connect first, then this package.
android {
    namespace = "com.lume.connect.universal.dev"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.lume.connect.dev"
        minSdk = 31
        targetSdk = 36
        versionCode = (findProperty("lume.versionCode") as String?)?.toInt() ?: 1
        versionName = (findProperty("lume.versionName") as String?) ?: "0.1.0-dev"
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
    implementation(project(":universal"))
}
