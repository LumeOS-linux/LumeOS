plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

// Universal Control's drag and drop: files dragged on the desktop and carried
// to the device by the pointer are dragged here like any Android drag.
// Framework APIs only; merged into the Lume Connect app.
android {
    namespace = "com.lume.connect.universal"
    compileSdk = 36

    defaultConfig {
        minSdk = 31
        consumerProguardFiles("consumer-rules.pro")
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
    testImplementation("junit:junit:4.13.2")
}
