plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "io.github.bartkrauler.regenschirm"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.github.bartkrauler.regenschirm"
        minSdk = 30
        targetSdk = 35
        // Wear OS code range: 20000 + n (mobile uses 10000 + n), shared applicationId.
        versionCode = 20019
        versionName = "1.11.0"
        // Many Wear OS watches run a 32-bit userspace even on 64-bit CPUs;
        // x86_64 covers the emulator. Follow -PrustAbi like the phone app.
        val rustAbis = (project.findProperty("rustAbi") as? String)
            ?.split(",")?.map { it.trim() }?.filter { it.isNotEmpty() }
            ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        ndk {
            abiFilters.addAll(rustAbis)
        }
    }

    // Same signing key as the phone app: identical applicationId and signature
    // keep Wear updates installable. A release build without secrets fails
    // unless the debug-key fallback is explicitly requested.
    val releaseSigningReady = listOf(
        System.getenv("REGENSCHIRM_KEYSTORE_PATH"),
        System.getenv("REGENSCHIRM_KEYSTORE_PASSWORD"),
        System.getenv("REGENSCHIRM_KEY_ALIAS"),
        System.getenv("REGENSCHIRM_KEY_PASSWORD"),
    ).all { !it.isNullOrBlank() }
    val allowDebugReleaseSigning =
        providers.gradleProperty("allowDebugReleaseSigning").isPresent ||
            System.getenv("REGENSCHIRM_ALLOW_DEBUG_SIGNING") == "1"

    signingConfigs {
        if (releaseSigningReady) {
            create("release") {
                storeFile = file(System.getenv("REGENSCHIRM_KEYSTORE_PATH"))
                storePassword = System.getenv("REGENSCHIRM_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("REGENSCHIRM_KEY_ALIAS")
                keyPassword = System.getenv("REGENSCHIRM_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            signingConfig = if (releaseSigningReady) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    if (!releaseSigningReady && !allowDebugReleaseSigning) {
        tasks.configureEach {
            if (name == "packageRelease" || name == "assembleRelease" || name == "bundleRelease") {
                doFirst {
                    throw GradleException(
                        "Release signing secrets are missing. Set REGENSCHIRM_KEYSTORE_PATH, " +
                            "REGENSCHIRM_KEYSTORE_PASSWORD, REGENSCHIRM_KEY_ALIAS and " +
                            "REGENSCHIRM_KEY_PASSWORD, or pass -PallowDebugReleaseSigning to sign " +
                            "a test build with the debug key.",
                    )
                }
            }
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
    packaging {
        resources {
            excludes += "/META-INF/{AL2.0,LGPL2.1}"
        }
    }
}

dependencies {
    implementation(project(":core-android"))
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.kotlinx.coroutines.android)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.graphics)
    implementation(libs.maplibre.android.sdk)
    implementation(libs.okhttp)
    // Wear OS (standalone, no GMS)
    implementation(libs.androidx.wear.compose.material3)
    implementation(libs.androidx.wear.compose.foundation)
    implementation(libs.androidx.wear.tiles)
    implementation(libs.androidx.wear.protolayout)
    implementation(libs.androidx.wear.protolayout.material3)
    implementation(libs.androidx.wear.complications.ktx)
    testImplementation(libs.junit)
}
