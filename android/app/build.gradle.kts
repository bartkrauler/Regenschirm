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
        minSdk = 26
        targetSdk = 35
        // Mobile code range: 10000 + n (Wear OS uses 20000 + n), shared applicationId.
        versionCode = 10002
        versionName = "1.4.0"
    }

    // Release signing comes from the release workflow's secrets. Local and CI
    // builds without them stay installable by falling back to the debug key.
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
    testOptions {
        unitTests {
            isIncludeAndroidResources = true
        }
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
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.kotlinx.coroutines.android)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.graphics)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material.icons.extended)
    implementation(libs.maplibre.android.sdk)
    implementation(libs.okhttp)
    implementation(libs.androidx.work.runtime.ktx)
    implementation(libs.androidx.glance.appwidget)
    implementation(libs.androidx.glance.material3)
    debugImplementation(libs.androidx.compose.ui.tooling)
    testImplementation(libs.junit)
    testImplementation(libs.androidx.work.testing)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation("net.java.dev.jna:jna:5.17.0")
}

tasks.withType<org.gradle.api.tasks.testing.Test>().configureEach {
    dependsOn(":core-android:buildFfiHostLib")
    val hostLibDir = rootProject.file("../crates/regenschirm-ffi/target/debug").absolutePath
    systemProperty("jna.library.path", hostLibDir)
    systemProperty("java.library.path", hostLibDir)
}
