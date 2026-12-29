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
        versionCode = 10019
        versionName = "1.11.0"
        // Keep packaging in step with the Rust build (rustAbis in :core-android):
        // a local -PrustAbi=… build must not ship native libraries for ABIs that
        // have no Rust library.
        val rustAbis = (project.findProperty("rustAbi") as? String)
            ?.split(",")?.map { it.trim() }?.filter { it.isNotEmpty() }
            ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        ndk {
            abiFilters.addAll(rustAbis)
        }
    }

    // Release signing comes from the release workflow's secrets. A release
    // build without them fails unless the debug-key fallback is explicitly
    // requested (-PallowDebugReleaseSigning or REGENSCHIRM_ALLOW_DEBUG_SIGNING=1).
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
        buildConfig = true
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
    testImplementation(libs.junit)
    testImplementation(libs.androidx.work.testing)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation(platform(libs.androidx.compose.bom))
    testImplementation(libs.androidx.compose.ui.test.junit4)
    testImplementation("net.java.dev.jna:jna:5.17.0")
    debugImplementation(libs.androidx.compose.ui.test.manifest)
}

tasks.withType<org.gradle.api.tasks.testing.Test>().configureEach {
    dependsOn(":core-android:buildFfiHostLib")
    val hostLibDir = rootProject.file("../crates/regenschirm-ffi/target/debug").absolutePath
    systemProperty("jna.library.path", hostLibDir)
    systemProperty("java.library.path", hostLibDir)
}
