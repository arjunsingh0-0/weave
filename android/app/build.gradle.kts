plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "org.weave.android"
    compileSdk = 34
    buildToolsVersion = "34.0.0"

    defaultConfig {
        applicationId = "org.weave.android"
        minSdk = 29
        targetSdk = 34
        versionCode = (project.findProperty("weaveVersionCode") as String?)?.toIntOrNull() ?: 1
        versionName = (project.findProperty("weaveVersionName") as String?) ?: "0.1.0"
    }

    signingConfigs {
        create("weave") {
            val customPath = project.findProperty("weaveKeystorePath") as String?
            storeFile = if (!customPath.isNullOrBlank()) {
                file(customPath)
            } else {
                file("${System.getProperty("user.home")}/.android/debug.keystore")
            }
            storePassword = (project.findProperty("weaveStorePassword") as String?) ?: "android"
            keyAlias = (project.findProperty("weaveKeyAlias") as String?) ?: "androiddebugkey"
            keyPassword = (project.findProperty("weaveKeyPassword") as String?) ?: "android"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            // Always sign with the exact same Weave keystore as local builds (verified in CI)
            signingConfig = signingConfigs.getByName("weave")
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
    }
    lint {
        checkReleaseBuilds = false
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.10.00"))
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    // Exact Ed25519 + X25519 + HKDF-SHA256 + ChaCha20-Poly1305 compatibility with Rust weaved
    implementation("org.bouncycastle:bcprov-jdk18on:1.80")
    testImplementation("junit:junit:4.13.2")
}
