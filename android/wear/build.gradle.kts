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
        versionCode = 20002
        versionName = "1.4.0"
    }

    // Same signing key as the phone app: identical applicationId and signature
    // keep Wear updates installable. Falls back to the debug key like `:app`.
    val releaseSigningReady = listOf(
        System.getenv("REGENSCHIRM_KEYSTORE_PATH"),
        System.getenv("REGENSCHIRM_KEYSTORE_PASSWORD"),
        System.getenv("REGENSCHIRM_KEY_ALIAS"),
        System.getenv("REGENSCHIRM_KEY_PASSWORD"),
    ).all { !it.isNullOrBlank() }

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
    implementation(libs.androidx.work.runtime.ktx)
    testImplementation(libs.junit)
}
